use std::io::{self, BufRead, IsTerminal, Write};
use std::sync::{Arc, Mutex};

use aos_core::BoxFuture;
use aos_harness::approval::{ApprovalRequest, Approver};

use crate::render::truncate_chars;

/// Unit: characters, truncation marker included; longer tool input is cut in the prompt (unchecked).
const MAX_INPUT_CHARS: usize = 2000;

/// Default-deny: approves only when `interactive` is set (test: src/approve.rs::tests::non_interactive_denies_without_reading).
/// Approves only on `y` or `yes` after trimming and case folding (test: src/approve.rs::tests::yes_allows, src/approve.rs::tests::other_answers_deny).
/// No flag or setting approves (unchecked).
pub struct TerminalApprover {
    io: Arc<Mutex<Io>>,
    interactive: bool,
}

struct Io {
    input: Box<dyn BufRead + Send>,
    output: Box<dyn Write + Send>,
}

impl TerminalApprover {
    /// With `interactive` false every request is denied and neither stream is touched (test: src/approve.rs::tests::non_interactive_denies_without_reading).
    pub fn new(
        input: Box<dyn BufRead + Send>,
        output: Box<dyn Write + Send>,
        interactive: bool,
    ) -> Self {
        Self {
            io: Arc::new(Mutex::new(Io { input, output })),
            interactive,
        }
    }

    /// Interactive only when stdin and stderr are both terminals; otherwise every request is denied (unchecked).
    pub fn stdio() -> Self {
        let interactive = io::stdin().is_terminal() && io::stderr().is_terminal();
        Self::new(
            Box::new(io::BufReader::new(io::stdin())),
            Box::new(io::stderr()),
            interactive,
        )
    }
}

impl Approver for TerminalApprover {
    /// A join failure, such as a panicked reader thread, denies (unchecked).
    fn approve<'a>(&'a self, req: &'a ApprovalRequest) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            if !self.interactive {
                return false;
            }
            let prompt = prompt_text(req);
            let io = Arc::clone(&self.io);
            tokio::task::spawn_blocking(move || ask(&io, &prompt))
                .await
                .unwrap_or(false)
        })
    }
}

/// EOF denies (test: src/approve.rs::tests::eof_denies).
/// A write failure, a read error or a poisoned lock denies (unchecked).
fn ask(io: &Mutex<Io>, prompt: &str) -> bool {
    let Ok(mut io) = io.lock() else {
        return false;
    };
    let Io { input, output } = &mut *io;
    if output
        .write_all(prompt.as_bytes())
        .and_then(|()| output.flush())
        .is_err()
    {
        return false;
    }
    let mut line = String::new();
    match input.read_line(&mut line) {
        Ok(0) | Err(_) => false,
        Ok(_) => is_yes(&line),
    }
}

/// Accepts only `y` or `yes` after trimming and case folding (test: src/approve.rs::tests::yes_allows).
/// Every other answer denies (test: src/approve.rs::tests::other_answers_deny).
fn is_yes(line: &str) -> bool {
    matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

fn prompt_text(req: &ApprovalRequest) -> String {
    let input = serde_json::to_string_pretty(&req.input).unwrap_or_else(|_| req.input.to_string());
    format!(
        "irreversible tool call: {}\n{}\nAllow? [y/N] ",
        req.tool,
        truncate_chars(&input, MAX_INPUT_CHARS)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use aos_tools::Risk;
    use serde_json::json;
    use std::io::{self, BufRead, Cursor, Read, Write};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Shared(Arc<Mutex<Vec<u8>>>);

    impl Write for Shared {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0
                .lock()
                .map_err(|_| io::ErrorKind::Other)?
                .extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Shared {
        fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
        }
    }

    struct Probe(Arc<AtomicBool>);

    impl Read for Probe {
        fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
            self.0.store(true, Ordering::SeqCst);
            Ok(0)
        }
    }

    impl BufRead for Probe {
        fn fill_buf(&mut self) -> io::Result<&[u8]> {
            self.0.store(true, Ordering::SeqCst);
            Ok(&[])
        }
        fn consume(&mut self, _amt: usize) {}
    }

    fn request() -> ApprovalRequest {
        ApprovalRequest {
            call_id: "c1".to_string(),
            tool: "bash".to_string(),
            input: json!({"command": "git push"}),
            risk: Risk::Irreversible,
        }
    }

    #[tokio::test]
    async fn non_interactive_denies_without_reading() {
        let touched = Arc::new(AtomicBool::new(false));
        let out = Shared::default();
        let approver = TerminalApprover::new(
            Box::new(Probe(touched.clone())),
            Box::new(out.clone()),
            false,
        );
        assert!(!approver.approve(&request()).await);
        assert!(
            !touched.load(Ordering::SeqCst),
            "non-interactive run must not read stdin"
        );
        assert!(
            out.text().is_empty(),
            "non-interactive run must not print a prompt"
        );
    }

    #[tokio::test]
    async fn yes_allows() {
        let out = Shared::default();
        let approver = TerminalApprover::new(
            Box::new(Cursor::new(b"  YES \n".to_vec())),
            Box::new(out.clone()),
            true,
        );
        assert!(approver.approve(&request()).await);
        let text = out.text();
        assert!(text.contains("irreversible tool call: bash"));
        assert!(text.contains("Allow? [y/N] "));
    }

    #[tokio::test]
    async fn other_answers_deny() {
        for answer in ["n\n", "\n", "maybe\n", "yess\n", "y e s\n"] {
            let approver = TerminalApprover::new(
                Box::new(Cursor::new(answer.as_bytes().to_vec())),
                Box::new(Shared::default()),
                true,
            );
            assert!(
                !approver.approve(&request()).await,
                "answer {answer:?} must deny"
            );
        }
    }

    #[tokio::test]
    async fn eof_denies() {
        let approver = TerminalApprover::new(
            Box::new(Cursor::new(Vec::new())),
            Box::new(Shared::default()),
            true,
        );
        assert!(!approver.approve(&request()).await);
    }
}
