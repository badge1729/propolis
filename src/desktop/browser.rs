//! Loopback host for the bundled renderer. Only the local picker supplies paths.
use super::{UI, bridge};
use anyhow::{Result, ensure};
use std::{
    io::{BufRead, BufReader, Read, Write, pipe},
    path::Path,
    process::Command,
    sync::mpsc::{Receiver, RecvTimeoutError, sync_channel},
    thread,
    time::{Duration, Instant},
};
use tiny_http::{Header, Method, Request, Response, Server};
use uuid::Uuid;

struct Viewer {
    server: Server,
    host: String,
    token: Uuid,
}

impl Viewer {
    fn bind() -> Result<Self> {
        let server = Server::http("127.0.0.1:0").map_err(anyhow::Error::from_boxed)?;
        let host = server.server_addr().to_string();
        Ok(Self {
            server,
            host,
            token: Uuid::new_v4(),
        })
    }

    fn serve(&self, mut input: impl Write, output: Receiver<String>) -> Result<()> {
        let mut last = Instant::now();
        while last.elapsed() < Duration::from_secs(120) {
            let Some(mut req) = self.server.recv_timeout(Duration::from_secs(1))? else {
                continue;
            };
            if header(&req, "Host") != self.host {
                req.respond(Response::empty(403))?;
                continue;
            }
            if req.method() == &Method::Get {
                asset(req)?;
                continue;
            }
            if req.method() != &Method::Post
                || req.url() != "/events"
                || header(&req, "Origin") != format!("http://{}", self.host)
                || header(&req, "Authorization") != format!("Bearer {}", self.token)
            {
                req.respond(Response::empty(403))?;
                continue;
            }
            let mut body = String::new();
            if !matches!(req.body_length(), Some(0..=8192))
                || req
                    .as_reader()
                    .take(8193)
                    .read_to_string(&mut body)
                    .is_err()
                || body.len() > 8192
                || body.contains(['\r', '\n'])
                || body.starts_with('@')
            {
                req.respond(Response::empty(400))?;
                continue;
            }
            if !body.is_empty() {
                writeln!(input, "{body}")?;
            }
            let mut events = String::new();
            let wait = if body.is_empty() {
                Duration::from_millis(180)
            } else {
                Duration::ZERO
            };
            match output.recv_timeout(wait) {
                Ok(line) => {
                    for line in std::iter::once(line).chain(output.try_iter().take(15)) {
                        if line == "@import" || line.starts_with("@export\t") {
                            let paths = match pick(line == "@import") {
                                Ok(paths) => paths.unwrap_or_default(),
                                Err(error) => {
                                    events.push_str(&serde_json::json!({"type":"transfer","message":error.to_string()}).to_string());
                                    events.push('\n');
                                    String::new()
                                }
                            };
                            writeln!(input, "@picked\t{paths}")?;
                        } else {
                            events.push_str(&line);
                            events.push('\n');
                        }
                    }
                }
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {}
            }
            last = Instant::now();
            req.respond(Response::from_string(events).with_header(no_store()))?;
        }
        Ok(())
    }
}

fn header<'a>(req: &'a Request, name: &'static str) -> &'a str {
    req.headers()
        .iter()
        .find(|h| h.field.equiv(name))
        .map_or("", |h| h.value.as_str())
}

fn no_store() -> Header {
    Header::from_bytes("Cache-Control", "no-store").unwrap()
}

fn asset(req: Request) -> Result<()> {
    let path = match req.url() {
        "/ui/home" => "ui/index.html",
        url => url.trim_start_matches('/'),
    };
    let Some((_, bytes)) = UI.iter().find(|(name, _)| *name == path) else {
        req.respond(Response::empty(404))?;
        return Ok(());
    };
    let mime = match path.rsplit('.').next() {
        Some("html") => "text/html; charset=utf-8",
        Some("css") => "text/css",
        Some("js") => "text/javascript",
        Some("svg") => "image/svg+xml",
        _ => "text/plain",
    };
    req.respond(
        Response::from_data(*bytes)
            .with_header(Header::from_bytes("Content-Type", mime).unwrap())
            .with_header(
                Header::from_bytes("Content-Security-Policy", "frame-ancestors 'none'").unwrap(),
            )
            .with_header(no_store()),
    )?;
    Ok(())
}

fn pick(import: bool) -> Result<Option<String>> {
    let choose = |save: bool, import: bool| -> Result<Option<String>> {
        let output = if cfg!(target_os = "macos") {
            let script = if save {
                r#"POSIX path of (choose file name with prompt "Export project" default name "Project.prop")"#
            } else if import {
                r#"POSIX path of (choose file with prompt "Import .prop project")"#
            } else {
                "POSIX path of (choose folder)"
            };
            Command::new("osascript").args(["-e", script]).output()?
        } else {
            let args = if save {
                ["--save", "--filename=Project.prop"]
            } else if import {
                ["--title=Import project", "--file-filter=*.prop"]
            } else {
                ["--directory", "--title=Choose parent folder"]
            };
            Command::new("zenity")
                .arg("--file-selection")
                .args(args)
                .output()
                .or_else(|_| {
                    Command::new("kdialog")
                        .arg(if save {
                            "--getsavefilename"
                        } else if import {
                            "--getopenfilename"
                        } else {
                            "--getexistingdirectory"
                        })
                        .output()
                })
                .map_err(|_| anyhow::anyhow!("Install Zenity or KDialog for archive dialogs."))?
        };
        if !output.status.success() {
            return Ok(None);
        }
        let path = String::from_utf8(output.stdout)?;
        let path = path.strip_suffix('\n').unwrap_or(&path);
        ensure!(
            Path::new(path).is_absolute() && !path.contains(['\t', '\r', '\n']),
            "Unsupported archive path"
        );
        Ok(Some(path.to_owned()))
    };
    if !import {
        return Ok(choose(true, false)?.map(|p| {
            if p.ends_with(".prop") {
                p
            } else {
                format!("{p}.prop")
            }
        }));
    }
    let Some(file) = choose(false, true)? else {
        return Ok(None);
    };
    let Some(parent) = choose(false, false)? else {
        return Ok(None);
    };
    let name = Path::new(&file)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !matches!(*s, "." | ".."))
        .unwrap_or("Imported project");
    Ok(Some(format!("{file}\t{parent}/{name}")))
}

pub(super) fn launch(
    project: &Path,
    library: Option<&Path>,
    selection: (bool, Option<Uuid>),
) -> Result<()> {
    let project = crate::transport::project_path(project)?;
    let library = library.map(crate::transport::project_path).transpose()?;
    let viewer = Viewer::bind()?;
    let start = if !selection.0 && selection.1.is_none() && library.is_none() {
        "home"
    } else {
        "index.html"
    };
    let url = format!("http://{}/ui/{start}#{}", viewer.host, viewer.token);
    let (input, writer) = pipe()?;
    let (reader, output) = pipe()?;
    let (tx, rx) = sync_channel(16);
    thread::spawn(move || {
        for line in BufReader::new(reader).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let monitor =
        thread::spawn(move || bridge::monitor(project, library, selection, None, input, output));
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    eprintln!("Propolis viewer (private link, Ctrl+C to stop): {url}");
    thread::spawn(move || {
        let _ = Command::new(opener).arg(url).status();
    });
    viewer.serve(writer, rx)?;
    monitor
        .join()
        .map_err(|_| anyhow::anyhow!("Viewer monitor stopped unexpectedly"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpStream;
    #[test]
    fn browser_restricts_access_and_keeps_native_dialogs_private() -> Result<()> {
        let _entry = launch;
        let viewer = Viewer::bind()?;
        let host = viewer.host.clone();
        let token = viewer.token.to_string();
        let (tx, rx) = sync_channel(1);
        tx.send(r#"{"type":"home"}"#.into())?;
        drop(tx);
        let server = thread::spawn(move || {
            let mut input = Vec::new();
            viewer.serve(&mut input, rx).unwrap();
            input
        });
        let request = |method: &str,
                       path: &str,
                       key: &str,
                       origin: &str,
                       body: &str|
         -> Result<String> {
            let mut stream = TcpStream::connect(&host)?;
            stream.set_read_timeout(Some(Duration::from_secs(5)))?;
            write!(
                stream,
                "{method} {path} HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{origin}\r\nAuthorization: Bearer {key}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )?;
            let mut response = String::new();
            stream.read_to_string(&mut response)?;
            Ok(response)
        };
        assert!(request("GET", "/ui/index.html", "", "", "")?.contains("app.js"));
        assert!(request("GET", "/../Cargo.toml", "", "", "")?.starts_with("HTTP/1.1 404"));
        assert!(request("POST", "/events", "wrong", &host, "")?.starts_with("HTTP/1.1 403"));
        assert!(request("POST", "/events", &token, "elsewhere", "")?.starts_with("HTTP/1.1 403"));
        for bad in ["@picked\tfile", "{}\n@picked\tfile"] {
            assert!(request("POST", "/events", &token, &host, bad)?.starts_with("HTTP/1.1 400"));
        }
        assert!(request("POST", "/events", &token, &host, "{}")?.contains("home"));
        let _ = request("POST", "/events", &token, &host, "");
        assert_eq!(server.join().unwrap(), b"{}\n");
        Ok(())
    }
}
