//! Translate prose as text. Only math nodes can supply math commands.
use super::*;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use std::fmt::Write;

fn escape(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\textbackslash{}"),
            '~' => out.push_str("\\textasciitilde{}"),
            '^' => out.push_str("\\textasciicircum{}"),
            '#' | '$' | '%' | '&' | '_' | '{' | '}' => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
}

fn math(s: &str) -> Result<()> {
    const ALLOWED: &str = "frac dfrac tfrac cfrac binom dbinom sqrt sum prod coprod int iint iiint oint lim liminf limsup max min inf sup log ln exp sin cos tan cot sec csc arcsin arccos arctan sinh cosh tanh det gcd lcm dim ker hom arg deg Pr mod bmod pmod pod operatorname text textrm textbf mathrm mathbb mathbf mathit mathcal mathsf mathfrak mathscr boldsymbol displaystyle textstyle scriptstyle scriptscriptstyle limits nolimits left right middle big bigg Big Bigg bigl bigr Bigl Bigr biggl biggr Biggl Biggr langle rangle lceil rceil lfloor rfloor lvert rvert lVert rVert vert Vert mid nmid parallel perp overline underline hat widehat tilde widetilde bar dot ddot vec overbrace underbrace overset underset boxed substack stackrel underbracket dots ldots cdots vdots ddots dotsb dotsc quad qquad space thinspace infty partial nabla forall exists nexists neg lnot implies iff land lor wedge vee bigwedge bigvee top bot emptyset varnothing in notin ni subset supset subseteq supseteq subsetneq supsetneq setminus smallsetminus cup cap bigcup bigcap union sqcup sqcap le leq ge geq neq ne lt gt leqslant geqslant ll gg lesssim gtrsim sim simeq approx equiv cong asymp propto prec succ preceq succeq not pm mp times div cdot ast star circ bullet oplus otimes ominus bigoplus bigotimes odot wr to mapsto gets rightarrow leftarrow leftrightarrow Rightarrow Leftarrow Leftrightarrow longrightarrow longleftarrow Longrightarrow Longleftrightarrow hookrightarrow uparrow downarrow therefore because colon mathrel mathbin mathop angle triangle square Box dagger ell hbar Re Im aleph alpha beta gamma delta epsilon varepsilon zeta eta theta vartheta iota kappa lambda mu nu xi pi varpi rho varrho sigma varsigma tau upsilon phi varphi chi psi omega Gamma Delta Theta Lambda Xi Pi Sigma Upsilon Phi Psi Omega";
    let mut depth = 0;
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '{' => depth += 1,
            '}' => {
                ensure!(depth > 0, "Unbalanced math braces");
                depth -= 1;
            }
            '\\' => {
                let name = std::iter::from_fn(|| it.next_if(char::is_ascii_alphabetic))
                    .collect::<String>();
                if name.is_empty() {
                    ensure!(
                        it.next().is_some_and(|c| "\\{}%&| !,;:_#".contains(c)),
                        "Unsupported math escape"
                    );
                } else if matches!(name.as_str(), "begin" | "end") {
                    ensure!(it.next() == Some('{'), "Expected math environment");
                    let env = it.by_ref().take_while(|c| *c != '}').collect::<String>();
                    ensure!(
                        matches!(
                            env.as_str(),
                            "aligned"
                                | "gathered"
                                | "cases"
                                | "matrix"
                                | "pmatrix"
                                | "bmatrix"
                                | "vmatrix"
                                | "smallmatrix"
                        ),
                        "Unsupported math environment"
                    );
                } else {
                    ensure!(
                        ALLOWED.split_whitespace().any(|x| x == name),
                        "Unsupported math command \\{name}"
                    );
                }
            }
            '%' | '#' | '$' => bail!("Escape {c} in math"),
            '^' if it.peek() == Some(&'^') => bail!("Unsupported TeX escape"),
            _ => (),
        }
    }
    ensure!(
        depth == 0 && !s.trim().is_empty(),
        "Empty math or unbalanced braces"
    );
    Ok(())
}
fn markdown(s: &str, title: bool) -> Result<String> {
    let mut out = String::new();
    for event in Parser::new_ext(s, Options::ENABLE_MATH) {
        match event {
            Event::Text(s) => {
                ensure!(
                    !s.contains('$'),
                    "Unmatched math delimiters. Check dollar signs and braces, or use inline code for literal dollar signs."
                );
                escape(&mut out, &s);
            }
            Event::Code(s) => {
                out.push_str("\\texttt{");
                escape(&mut out, &s);
                out.push('}');
            }
            Event::InlineMath(s) => {
                math(&s)?;
                write!(out, "\\({s}\\)")?;
            }
            Event::DisplayMath(s) if !title => {
                math(&s)?;
                write!(out, "\\[\n{}\n\\]", s.trim())?;
            }
            Event::Start(Tag::Paragraph) => (),
            Event::End(TagEnd::Paragraph) if title => (),
            Event::End(TagEnd::Paragraph) => out.push_str("\n\n"),
            Event::Start(Tag::Strong) => out.push_str("\\textbf{"),
            Event::Start(Tag::Emphasis) => out.push_str("\\emph{"),
            Event::End(TagEnd::Strong | TagEnd::Emphasis | TagEnd::Heading(_) | TagEnd::Link) => {
                out.push('}')
            }
            Event::Start(Tag::Link { dest_url, .. }) if dest_url.starts_with("https://") => {
                out.push_str("\\href{");
                escape(&mut out, &dest_url);
                out.push_str("}{");
            }
            Event::Start(Tag::Heading { level, .. }) if !title => {
                out.push_str(match level as u8 {
                    1 | 2 => "\\section*{",
                    3 => "\\subsection*{",
                    _ => "\\paragraph{",
                });
            }
            Event::Start(Tag::List(start)) if !title => out.push_str(if start.is_some() {
                "\\begin{enumerate}\n"
            } else {
                "\\begin{itemize}\n"
            }),
            Event::End(TagEnd::List(ordered)) => out.push_str(if ordered {
                "\\end{enumerate}\n"
            } else {
                "\\end{itemize}\n"
            }),
            Event::Start(Tag::Item) => out.push_str("\\item "),
            Event::End(TagEnd::Item) | Event::SoftBreak => out.push('\n'),
            Event::HardBreak => out.push_str("\\\\\n"),
            Event::Start(Tag::BlockQuote(_)) if !title => out.push_str("\\begin{quote}\n"),
            Event::End(TagEnd::BlockQuote(_)) => out.push_str("\\end{quote}\n"),
            Event::Rule if !title => out.push_str("\\medskip\\hrule\\medskip\n"),
            _ => bail!(
                "Use Markdown prose, headings, lists, inline code, HTTPS links and dollar-delimited LaTeX in the paper"
            ),
        }
    }
    Ok(out)
}
pub(super) fn render(m: &Manuscript, theorem: &str) -> Result<String> {
    let mut tex = include_str!("../../templates/paper.tex").to_owned();
    tex.push_str(&markdown(&m.title, true)?);
    tex.push_str("\\par}\n");
    let authors = m.authors();
    if !authors.is_empty() {
        tex.push_str("\\medskip{\\large ");
        escape(&mut tex, &authors);
        tex.push_str("\\par}\n");
    }
    tex.push_str("\\end{center}\n\\medskip\n");
    tex.push_str(&markdown(&m.body, false)?);
    tex.push_str("\n\\par\\bigskip\\noindent\\rule{\\linewidth}{0.4pt}\\par\n\\noindent{\\small\\color{ink}\\textbf{Formalization.} The accompanying Lean proof establishes \\texttt{");
    escape(&mut tex, theorem);
    tex.push_str("} using ");
    escape(&mut tex, &m.pin.replace("leanprover/lean4:v", "Lean "));
    tex.push_str(".}\\par\n\\end{document}\n");
    Ok(tex)
}

// Only paper exports need TeX. Prefer a configured installation.
fn tectonic(deadline: &Deadline) -> Result<PathBuf> {
    use std::env::{
        self,
        consts::{ARCH, EXE_SUFFIX, OS},
    };
    let exe = format!("tectonic{EXE_SUFFIX}");
    if let Some(path) = env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .filter(|p| p.is_absolute())
        .map(|p| p.join(&exe))
        .find(|p| p.is_file())
    {
        return Ok(path);
    }
    let (asset, sha) = match (OS, ARCH) {
        ("windows", "x86_64") => (
            "tectonic-0.17.0-x86_64-pc-windows-msvc.zip",
            "f61ce51f0b0ade1015b7de7ef368541c5424e9756ecbd0d7af97d6d48030845f",
        ),
        ("linux", "x86_64") => (
            "tectonic-0.17.0-x86_64-unknown-linux-musl.tar.gz",
            "8533d07f9ccbd7a65824b9e0459041bca34af1eb33daba48f59215593753a3b7",
        ),
        ("linux", "aarch64") => (
            "tectonic-0.17.0-aarch64-unknown-linux-musl.tar.gz",
            "b10954a95404f3ab2328d2fa59a5ebab8e657f893fab096f98be8db7c0c979b8",
        ),
        ("macos", "x86_64") => (
            "tectonic-0.17.0-x86_64-apple-darwin.tar.gz",
            "7c90ef5b6ddb1eb1937e4337add5237b79338e4b9676459fa91187d24d6cdf80",
        ),
        ("macos", "aarch64") => (
            "tectonic-0.17.0-aarch64-apple-darwin.tar.gz",
            "a3f1cac7c5678f01661a92212f58480ae3b0634115d880dbc59e2953ded45667",
        ),
        _ => bail!("Install Tectonic on PATH to export a paper"),
    };
    let cache = env::home_dir()
        .context("Install Tectonic on PATH")?
        .join(".cache/propolis");
    let dest = cache.join("tectonic-0.17.0").join(&exe);
    if !dest.is_file() {
        fs::create_dir_all(&cache)?;
        let tmp = tempfile::tempdir_in(&cache)?;
        crate::process::unpack(
            tmp.path(),
            "tectonic-typesetting/tectonic/releases/download/tectonic%400.17.0",
            asset,
            sha,
            deadline,
        )
        .context("Fetching Tectonic. For offline use install it on PATH.")?;
        ensure!(
            tmp.path().join(&exe).is_file(),
            "Missing Tectonic executable"
        );
        fs::remove_file(tmp.path().join(asset))?;
        if let Err(e) = fs::rename(tmp.path(), dest.parent().unwrap())
            && !dest.is_file()
        {
            return Err(e.into());
        }
    }
    Ok(dest)
}

pub(super) fn compile(tex: &str, updated: &str, deadline: &Deadline) -> Result<Vec<u8>> {
    let dir = tempfile::tempdir()?;
    fs::write(dir.path().join("Paper.tex"), tex)?;
    let mut cmd = std::process::Command::new(tectonic(deadline)?);
    cmd.current_dir(dir.path())
        .env(
            "SOURCE_DATE_EPOCH",
            updated.parse::<jiff::Timestamp>()?.as_second().to_string(),
        )
        .args(["--untrusted", "--keep-logs", "Paper.tex"]);
    crate::process::capture(cmd, deadline)
        .context("Typesetting failed. Install Tectonic on PATH and check the manuscript math.")?;
    let log = String::from_utf8(crate::read_bounded(
        &dir.path().join("Paper.log"),
        16 << 20,
    )?)?;
    if let Some(line) = log.lines().find(|s| {
        s.contains("Missing character:")
            || s.contains("undefined references")
            || s.contains("Overfull \\hbox")
    }) {
        bail!("Check the paper's notation or line breaks: {line}");
    }
    let pdf = crate::read_bounded(&dir.path().join("Paper.pdf"), 256 << 20)?;
    ensure!(
        pdf.starts_with(b"%PDF-") && pdf.ends_with(b"%%EOF\n"),
        "Incomplete PDF"
    );
    Ok(pdf)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prose_cannot_inject_tex() {
        assert_eq!(markdown(r"50% & a_b", true).unwrap(), r"50\% \& a\_b");
        for s in [
            r"$\input{secrets}$",
            r"$\end{document}$",
            r"$^^41$",
            r"$\csname x\endcsname$",
            r"$x}$",
            "![image](file)",
            "<script>",
        ] {
            assert!(markdown(s, false).is_err(), "{s}");
        }
    }
    #[test]
    fn article_math_and_headings() {
        let rendered = markdown(
            "## Proof\n\nLet $n \\in \\mathbb{N}$.\n\n$$\n\\sum_{i=1}^n i = \\frac{n(n+1)}{2}.\n$$",
            false,
        )
        .unwrap();
        assert!(rendered.contains(r"\section*{Proof}"));
        assert!(rendered.contains(r"\(n \in \mathbb{N}\)"));
        assert!(rendered.contains("\\[\n\\sum"));
    }
}
