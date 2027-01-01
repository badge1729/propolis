//! Loopback host for the bundled renderer. Only the local picker supplies paths.
use super::{UI, bridge};
use anyhow::{Result, ensure};
use std::{
    collections::BTreeMap,
    io::{Read, Write, pipe},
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

// Browsers scope localStorage to the random loopback port. Only carry these
// small display settings across launches. Credentials stay in the tab.
#[derive(Default)]
struct Preferences(BTreeMap<String, String>);

impl Preferences {
    fn load(path: Option<&Path>) -> Self {
        path.and_then(|p| crate::read_bounded(p, 8192).ok())
            .and_then(|data| Self::parse(&data))
            .unwrap_or_default()
    }

    fn parse(data: &[u8]) -> Option<Self> {
        let mut values: BTreeMap<String, String> = serde_json::from_slice(data).ok()?;
        values.retain(|name, value| match name.as_str() {
            "wrap" | "contrast" | "seconds" | "left" => matches!(value.as_str(), "0" | "1"),
            "left-width" => value.parse::<u16>().is_ok(),
            "grouping" => matches!(value.as_str(), "agent" | "area"),
            "last-session" => value.len() <= 256,
            _ => false,
        });
        Some(Self(values))
    }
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

    // One renderer owns this stream. A second attach replaces it, closing
    // the input and starting a fresh monitor before serving its first poll.
    fn serve(
        &self,
        page: &mut Option<Uuid>,
        settings: Option<&Path>,
        mut input: impl Write,
        output: Receiver<String>,
    ) -> Result<bool> {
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
                || !matches!(req.url(), "/events" | "/attach" | "/preferences")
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
            if req.url() == "/attach" {
                let id = Uuid::new_v4();
                let response =
                    serde_json::json!({"page": id, "preferences":Preferences::load(settings).0});
                req.respond(Response::from_string(response.to_string()).with_header(no_store()))?;
                if page.replace(id).is_some() {
                    return Ok(true);
                }
                last = Instant::now();
                continue;
            }
            if !page.is_some_and(|id| header(&req, "X-Propolis-Page") == id.to_string()) {
                req.respond(Response::empty(409))?;
                continue;
            }
            if req.url() == "/preferences" {
                if let (Some(path), Some(prefs)) = (settings, Preferences::parse(body.as_bytes())) {
                    let _ = crate::transport::publish(path, &serde_json::to_vec(&prefs.0)?);
                }
                req.respond(Response::empty(204))?;
                continue;
            }
            if !body.is_empty() {
                writeln!(input, "{body}")?;
            }
            let wait = if body.is_empty() {
                Duration::from_millis(180)
            } else {
                Duration::ZERO
            };
            // A single message can be an entire investigation. Pass its
            // allocation through instead of joining a batch of snapshots.
            let event = match output.recv_timeout(wait) {
                Ok(line) if line == "@import" || line.starts_with("@export\t") => {
                    match pick(line == "@import") {
                        Ok(paths) => writeln!(input, "@picked\t{}", paths.unwrap_or_default())?,
                        Err(error) => {
                            let message = error.to_string().replace(['\r', '\n'], " ");
                            writeln!(input, "@pick-error\t{message}")?;
                        }
                    }
                    String::new()
                }
                Ok(line) => line,
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => String::new(),
            };
            last = Instant::now();
            req.respond(Response::from_string(event).with_header(no_store()))?;
        }
        Ok(false)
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
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    eprintln!("Propolis viewer (private link, Ctrl+C to stop): {url}");
    thread::spawn(move || {
        let _ = Command::new(opener).arg(url).status();
    });
    let settings = std::env::current_exe()
        .ok()
        .and_then(|exe| crate::transport::catalog::catalog(&exe).ok())
        .map(|path| path.with_extension("preferences"));
    let mut page = None;
    loop {
        let (input, writer) = pipe()?;
        let (tx, rx) = sync_channel(1);
        let (project, library) = (project.clone(), library.clone());
        let monitor = thread::spawn(move || {
            bridge::monitor(project, library, selection, None, input, |message| {
                // A reload drops the old page's receiver and closes its input.
                let _ = tx.send(message.to_string());
                Ok(())
            })
        });
        let reload = viewer.serve(&mut page, settings.as_deref(), writer, rx);
        monitor
            .join()
            .map_err(|_| anyhow::anyhow!("Viewer monitor stopped unexpectedly"))??;
        if !reload? {
            return Ok(());
        }
    }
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
        let settings = tempfile::tempdir()?;
        let server = thread::spawn(move || {
            let mut input = Vec::new();
            let mut page = None;
            for expected in [true, false] {
                let (tx, rx) = sync_channel(2);
                tx.send(r#"{"type":"home"}"#.into()).unwrap();
                tx.send(r#"{"type":"sessions"}"#.into()).unwrap();
                drop(tx);
                let reload = viewer
                    .serve(
                        &mut page,
                        Some(&settings.path().join("preferences")),
                        &mut input,
                        rx,
                    )
                    .unwrap();
                assert_eq!(reload, expected);
            }
            input
        });
        let page = std::cell::RefCell::new(String::new());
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
                "{method} {path} HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{origin}\r\nAuthorization: Bearer {key}\r\nX-Propolis-Page: {}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                page.borrow(),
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
        let attach = || -> Result<serde_json::Value> {
            let reply = request("POST", "/attach", &token, &host, "")?;
            Ok(serde_json::from_str(
                reply.split_once("\r\n\r\n").unwrap().1,
            )?)
        };
        assert!(request("POST", "/events", &token, &host, "")?.starts_with("HTTP/1.1 409"));
        *page.borrow_mut() = attach()?["page"].as_str().unwrap().into();
        assert!(
            request(
                "POST",
                "/preferences",
                &token,
                &host,
                r#"{"wrap":"0","token":"ignored"}"#
            )?
            .starts_with("HTTP/1.1 204")
        );
        let replacement = attach()?;
        assert_eq!(replacement["preferences"], serde_json::json!({"wrap":"0"}));
        assert!(request("POST", "/events", &token, &host, "{}")?.starts_with("HTTP/1.1 409"));
        *page.borrow_mut() = replacement["page"].as_str().unwrap().into();
        for bad in ["@picked\tfile", "{}\n@picked\tfile"] {
            assert!(request("POST", "/events", &token, &host, bad)?.starts_with("HTTP/1.1 400"));
        }
        assert!(request("POST", "/events", &token, &host, "{}")?.ends_with(r#"{"type":"home"}"#));
        assert!(request("POST", "/events", &token, &host, "")?.ends_with(r#"{"type":"sessions"}"#));
        let _ = request("POST", "/events", &token, &host, "");
        assert_eq!(server.join().unwrap(), b"{}\n");
        Ok(())
    }
}
