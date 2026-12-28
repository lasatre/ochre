//! What `ssh` wants to know from the person. It cannot ask in a terminal, so it starts the program
//! in `SSH_ASKPASS` with its question: Ochre again, which hands the question to the window over
//! loopback and prints the answer. An answer is in no file, no argument and no environment.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

/// Where the window listens and the word that opens it: `<port>:<secret>`.
const WHERE: &str = "OCHRE_SSH_ASK";
/// How long the program that asks may take to say or to hear something.
const LIMIT: Duration = Duration::from_secs(5);
const LONGEST: u64 = 16 * 1024;
/// What `ssh` says of its question: `none` for words that want no answer.
const HINT: &str = "SSH_ASKPASS_PROMPT";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Whether to trust a computer never seen before.
    HostKey,
    /// Of a key on this computer.
    Passphrase,
    /// A password or a code for the other computer, which wrote the question itself.
    Secret,
    /// No question: a security key waits to be touched. Only giving up answers it.
    Touch,
}

/// A question of `ssh`. Dropping it, or answering `None`, gives the attempt up.
#[derive(Debug)]
pub struct Question {
    /// Another one for each question of this process.
    pub id: u64,
    /// The computer it is about, as the person wrote it.
    pub target: String,
    pub kind: Kind,
    /// The words of `ssh`, or of the other computer.
    pub text: String,
    /// The last answer to the same question was wrong.
    pub again: bool,
    answer: oneshot::Sender<Option<String>>,
}

impl Question {
    /// A question and what waits for its answer.
    pub fn new(
        target: String,
        kind: Kind,
        text: String,
        again: bool,
    ) -> (Self, impl Future<Output = Option<String>> + Send) {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let (answer, answered) = oneshot::channel();
        let question = Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            target,
            kind,
            text,
            again,
            answer,
        };
        (question, async { answered.await.ok().flatten() })
    }

    /// A [`Kind::HostKey`] is trusted with [`Self::trust`].
    pub fn answer(self, answer: Option<String>) {
        let _ = self.answer.send(answer);
    }

    pub fn trust(self, yes: bool) {
        self.answer(yes.then(|| "yes".to_owned()));
    }
}

#[derive(Debug)]
pub enum Told {
    Asks(Question),
    /// Nobody waits for the answer to the question with this id any more. Comes for every one.
    Over(u64),
}

/// Shows a question to the person.
pub type Asker = Arc<dyn Fn(Told) + Send + Sync>;

#[derive(Serialize, Deserialize)]
struct Asked {
    secret: String,
    text: String,
    touch: bool,
}

fn kind(text: &str) -> Kind {
    if text.contains("authenticity of host") && text.contains("(yes/no") {
        Kind::HostKey
    } else if text.starts_with("Enter passphrase for ") {
        Kind::Passphrase
    } else {
        Kind::Secret
    }
}

/// The text as it may be shown: `ssh` passes on what the other computer wrote.
fn shown(text: &str) -> String {
    let hidden = |c: char| {
        c.is_control() && c != '\n'
            || matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    let text: String = text.chars().filter(|c| !hidden(*c)).take(1500).collect();
    text.trim().to_owned()
}

/// Takes the questions of one `ssh`.
pub(crate) struct Desk {
    listener: TcpListener,
    secret: String,
    /// How many questions are with the person, who may take their time.
    pub(crate) waits: Arc<AtomicUsize>,
    /// Whether there was a question at all.
    pub(crate) asked: AtomicBool,
}

impl Desk {
    pub(crate) async fn open() -> io::Result<Self> {
        Ok(Self {
            listener: TcpListener::bind("127.0.0.1:0").await?,
            secret: [uuid::Uuid::new_v4(), uuid::Uuid::new_v4()]
                .map(|part| part.simple().to_string())
                .concat(),
            waits: Arc::default(),
            asked: AtomicBool::new(false),
        })
    }

    /// Makes `ssh` ask here through `program`.
    pub(crate) fn serve_to(
        &self,
        ssh: &mut tokio::process::Command,
        program: &Path,
    ) -> io::Result<()> {
        let port = self.listener.local_addr()?.port();
        ssh.env(WHERE, format!("{port}:{}", self.secret))
            .env("SSH_ASKPASS", program)
            .env("SSH_ASKPASS_REQUIRE", "force");
        // An `ssh` from before 2020 knows only this sign that there is a screen.
        if std::env::var_os("DISPLAY").is_none() {
            ssh.env("DISPLAY", "ochre");
        }
        Ok(())
    }

    /// Answers until the person gives up. `ssh` waits for that answer until what this returns is
    /// dropped.
    pub(crate) async fn attend(&self, asker: &Asker, target: &str) -> TcpStream {
        let mut last = None;
        // Side by side: `ssh` can go on to the next one while a key waits to be touched.
        let mut open = tokio::task::JoinSet::new();
        loop {
            let accepted = tokio::select! {
                accepted = self.listener.accept() => accepted,
                Some(given_up) = open.join_next() => match given_up {
                    Ok(Some(held)) => return held,
                    _ => continue,
                },
            };
            let Some((kind, text, stream)) = self.asked(accepted).await else {
                continue;
            };
            let again = kind != Kind::Touch && last.as_ref() == Some(&text);
            let (question, answered) = Question::new(target.to_owned(), kind, shown(&text), again);
            last = Some(text);
            self.waits.fetch_add(1, Ordering::Relaxed);
            let with_person = WithPerson {
                id: question.id,
                asker: asker.clone(),
                waits: self.waits.clone(),
            };
            asker(Told::Asks(question));
            open.spawn(answer(answered, stream, with_person));
        }
    }

    /// Waits for a question nobody will answer. `ssh` waits too, until what comes with it is
    /// dropped.
    pub(crate) async fn question(&self) -> (Kind, TcpStream) {
        loop {
            let accepted = self.listener.accept().await;
            if let Some((kind, _, stream)) = self.asked(accepted).await {
                return (kind, stream);
            }
        }
    }

    async fn asked(
        &self,
        accepted: io::Result<(TcpStream, std::net::SocketAddr)>,
    ) -> Option<(Kind, String, TcpStream)> {
        let Ok((stream, _)) = accepted else {
            tokio::time::sleep(Duration::from_millis(100)).await;
            return None;
        };
        let heard = tokio::time::timeout(LIMIT, self.hear(stream)).await;
        let (asked, stream) = heard.ok()??;
        self.asked.store(true, Ordering::Relaxed);
        let kind = match asked.touch {
            true => Kind::Touch,
            false => kind(&asked.text),
        };
        Some((kind, asked.text, stream))
    }

    async fn hear(&self, stream: TcpStream) -> Option<(Asked, TcpStream)> {
        let mut stream = tokio::io::BufReader::new(stream);
        let mut line = String::new();
        let mut limited = (&mut stream).take(LONGEST);
        limited.read_line(&mut line).await.ok()?;
        let asked: Asked = serde_json::from_str(&line).ok()?;
        (asked.secret == self.secret).then(|| (asked, stream.into_inner()))
    }
}

/// However a question ends, who shows it hears of it.
struct WithPerson {
    id: u64,
    asker: Asker,
    waits: Arc<AtomicUsize>,
}

impl Drop for WithPerson {
    fn drop(&mut self) {
        self.waits.fetch_sub(1, Ordering::Relaxed);
        (self.asker)(Told::Over(self.id));
    }
}

/// Hands the answer on. When the person gives up, that is what `ssh` still waits at.
async fn answer(
    answered: impl Future<Output = Option<String>>,
    mut stream: TcpStream,
    with_person: WithPerson,
) -> Option<TcpStream> {
    let answer = tokio::select! {
        answer = answered => answer,
        // It says nothing more: `ssh` ended the program that asks.
        _ = stream.read_u8() => return None,
    };
    drop(with_person);
    let Some(answer) = answer else {
        return Some(stream);
    };
    let _ = tokio::time::timeout(LIMIT, tell(stream, &answer)).await;
    None
}

async fn tell(mut stream: TcpStream, answer: &str) -> io::Result<()> {
    let line = serde_json::to_string(answer)?;
    stream.write_all(line.as_bytes()).await?;
    stream.write_all(b"\n").await
}

/// The other half: when `ssh` started this process to ask something, does that and returns how
/// it went. For the first line of `main`.
pub fn answer_if_asked() -> Option<bool> {
    let place = std::env::var(WHERE).ok()?;
    let text = std::env::args_os().nth(1).unwrap_or_default();
    Some(ask(&place, &text.to_string_lossy()).is_some())
}

fn ask(place: &str, text: &str) -> Option<()> {
    let (port, secret) = place.split_once(':')?;
    let stream = std::net::TcpStream::connect(("127.0.0.1", port.parse().ok()?)).ok()?;
    let text = text.chars().take(2000).collect();
    let secret = secret.to_owned();
    // It runs until `ssh` ends it.
    let touch = std::env::var(HINT).is_ok_and(|hint| hint == "none");
    let asked = Asked {
        secret,
        text,
        touch,
    };
    let line = serde_json::to_string(&asked).ok()?;
    (&stream).write_all(format!("{line}\n").as_bytes()).ok()?;
    let mut line = String::new();
    let mut from = BufReader::new((&stream).take(LONGEST));
    from.read_line(&mut line).ok()?;
    let answer: String = serde_json::from_str(&line).ok()?;
    let mut out = io::stdout();
    out.write_all(format!("{answer}\n").as_bytes()).ok()?;
    out.flush().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_is_told_by_its_words_and_shown_without_tricks() {
        let host = "The authenticity of host 'box (192.0.2.1)' can't be established.\n\
            ED25519 key fingerprint is SHA256:abc.\n\
            Are you sure you want to continue connecting (yes/no/[fingerprint])? ";
        assert_eq!(kind(host), Kind::HostKey);
        assert_eq!(kind("Enter passphrase for key '/x/id': "), Kind::Passphrase);
        assert_eq!(kind("me@box's password: "), Kind::Secret);
        assert_eq!(kind("(me@box) Enter passphrase for x"), Kind::Secret);
        assert_eq!(shown(" a\u{1b}[2J\u{202e}b\nc\u{7} "), "a[2Jb\nc");
        assert_eq!(shown(&"x".repeat(9000)).len(), 1500);
    }
}
