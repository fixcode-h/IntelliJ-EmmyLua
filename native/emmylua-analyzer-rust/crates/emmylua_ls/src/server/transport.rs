//! IntelliJ-EmmyLua: the pipe (or socket) to the client.
//!
//! `lsp_server::Connection` takes outgoing messages as `serde_json::Value`
//! trees and turns them into text on its writer thread. The tree of a reply
//! with 130,000 locations is some 300 MB in small pieces, and freeing it on
//! another thread than the one that built it left most of those pages with the
//! process. Here a message becomes text where it is made and only the text
//! travels to the writer thread.

use std::{
    io::{self, BufRead, BufReader, Write},
    net::{TcpListener, TcpStream, ToSocketAddrs},
    sync::mpsc as sync_mpsc,
    thread::{self, JoinHandle},
};

use lsp_server::{ErrorCode, Message, RequestId, Response};
use serde::Serialize;
use tokio::sync::mpsc;

/// Messages that may wait for the writer before senders block, so a client
/// that stops reading does not make the queue grow without limit.
const OUTBOX_MESSAGES: usize = 256;

/// The way out to the client. Cheap to clone; messages leave in the order sent.
#[derive(Clone)]
pub struct Outbox {
    texts: sync_mpsc::SyncSender<String>,
}

#[derive(Serialize)]
struct Envelope<T> {
    jsonrpc: &'static str,
    #[serde(flatten)]
    message: T,
}

#[derive(Serialize)]
struct Reply<'a, T> {
    id: &'a RequestId,
    result: &'a T,
}

#[derive(Serialize)]
struct Call<'a, P> {
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<&'a RequestId>,
    method: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    params: Option<P>,
}

impl Outbox {
    pub fn new() -> (Self, sync_mpsc::Receiver<String>) {
        let (texts, receiver) = sync_mpsc::sync_channel(OUTBOX_MESSAGES);
        (Self { texts }, receiver)
    }

    /// Answers a request. A result that cannot be written as JSON is answered
    /// with an internal error, so the client is never left waiting.
    pub fn reply<T: Serialize>(&self, id: &RequestId, result: &T) {
        if !self.write(Reply { id, result }) {
            self.send(Response::new_err(
                id.clone(),
                ErrorCode::InternalError as i32,
                "the result could not be written as JSON".to_string(),
            ));
        }
    }

    pub fn notify<P: Serialize>(&self, method: &str, params: P) {
        self.write(Call {
            id: None,
            method,
            params: Some(params),
        });
    }

    pub fn request<P: Serialize>(&self, id: &RequestId, method: &str, params: Option<P>) {
        self.write(Call {
            id: Some(id),
            method,
            params,
        });
    }

    /// Sends a message that is already built.
    pub fn send(&self, message: impl Into<Message>) {
        self.write(message.into());
    }

    /// Returns `false` when the message has no JSON form. A client that is gone
    /// is no failure: the main loop ends on its own once the input closes.
    fn write(&self, message: impl Serialize) -> bool {
        let envelope = Envelope {
            jsonrpc: "2.0",
            message,
        };
        match serde_json::to_string(&envelope) {
            Ok(text) => {
                let _ = self.texts.send(text);
                true
            }
            Err(err) => {
                log::error!("failed to write a message as JSON: {err}");
                false
            }
        }
    }
}

/// The next message in `texts`, `None` when none comes within `timeout`.
#[cfg(all(test, feature = "slow-tests"))]
pub fn next_message(
    texts: &sync_mpsc::Receiver<String>,
    timeout: std::time::Duration,
) -> Option<Message> {
    let text = texts.recv_timeout(timeout).ok()?;
    Some(serde_json::from_str(&text).expect("a JSON-RPC message"))
}

/// The threads that own the two ends of the pipe.
pub struct IoThreads {
    reader: JoinHandle<io::Result<()>>,
    writer: JoinHandle<io::Result<()>>,
}

impl IoThreads {
    /// The reader ends with the `exit` notification or the end of the input,
    /// the writer once every [`Outbox`] is gone.
    pub fn join(self) -> io::Result<()> {
        for thread in [self.reader, self.writer] {
            match thread.join() {
                Ok(result) => result?,
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
        Ok(())
    }
}

type Transport = (Outbox, mpsc::UnboundedReceiver<Message>, IoThreads);

pub fn stdio() -> io::Result<Transport> {
    start(|| io::stdin().lock(), || io::stdout().lock())
}

/// Waits for one client to connect to `addr`.
pub fn listen(addr: impl ToSocketAddrs) -> io::Result<Transport> {
    let (stream, _) = TcpListener::bind(addr)?.accept()?;
    let input: TcpStream = stream.try_clone()?;
    start(move || BufReader::new(input), move || stream)
}

/// The ends are opened on their own threads: the locks of stdin and stdout
/// cannot move between threads.
fn start<R: BufRead, W: Write>(
    open_input: impl FnOnce() -> R + Send + 'static,
    open_output: impl FnOnce() -> W + Send + 'static,
) -> io::Result<Transport> {
    let (outbox, texts) = Outbox::new();
    let (messages, inbox) = mpsc::unbounded_channel();
    let writer = thread::Builder::new()
        .name("LspServerWriter".to_string())
        .spawn(move || write_all(texts, &mut open_output()))?;
    let reader = thread::Builder::new()
        .name("LspServerReader".to_string())
        .spawn(move || read_all(&mut open_input(), messages))?;
    Ok((outbox, inbox, IoThreads { reader, writer }))
}

fn write_all(texts: sync_mpsc::Receiver<String>, output: &mut impl Write) -> io::Result<()> {
    for text in texts {
        log::debug!("> {text}");
        write!(output, "Content-Length: {}\r\n\r\n", text.len())?;
        output.write_all(text.as_bytes())?;
        output.flush()?;
    }
    Ok(())
}

fn read_all(input: &mut impl BufRead, messages: mpsc::UnboundedSender<Message>) -> io::Result<()> {
    while let Some(message) = Message::read(input)? {
        let is_exit = matches!(&message, Message::Notification(it) if it.method == "exit");
        if messages.send(message).is_err() || is_exit {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lsp_server::{Notification, Request};
    use serde_json::json;

    fn sent(send: impl FnOnce(&Outbox)) -> Vec<String> {
        let (outbox, texts) = Outbox::new();
        send(&outbox);
        drop(outbox);
        texts.into_iter().collect()
    }

    #[test]
    fn messages_are_written_as_json_rpc() {
        let id = RequestId::from(7);
        let texts = sent(|outbox| {
            outbox.reply(&id, &vec![1, 2]);
            outbox.reply(&id, &None::<i32>);
            outbox.reply(&RequestId::from("a\"b".to_string()), &());
            outbox.notify("n", json!({ "x": 1 }));
            outbox.request(&id, "r", Some("p"));
            outbox.request(&id, "r", None::<()>);
            outbox.send(Response::new_err(id.clone(), 5, "no".to_string()));
        });
        assert_eq!(
            texts,
            [
                r#"{"jsonrpc":"2.0","id":7,"result":[1,2]}"#,
                r#"{"jsonrpc":"2.0","id":7,"result":null}"#,
                r#"{"jsonrpc":"2.0","id":"a\"b","result":null}"#,
                r#"{"jsonrpc":"2.0","method":"n","params":{"x":1}}"#,
                r#"{"jsonrpc":"2.0","id":7,"method":"r","params":"p"}"#,
                r#"{"jsonrpc":"2.0","id":7,"method":"r"}"#,
                r#"{"jsonrpc":"2.0","id":7,"error":{"code":5,"message":"no"}}"#,
            ]
        );
    }

    #[test]
    fn a_result_without_json_form_is_answered_with_an_error() {
        // JSON object keys must be strings.
        let result = std::collections::HashMap::from([(vec![1], 1)]);
        let texts = sent(|outbox| outbox.reply(&RequestId::from(1), &result));
        assert_eq!(texts.len(), 1);
        assert!(texts[0].contains(r#""error":{"code":-32603"#), "{texts:?}");
    }

    #[test]
    fn messages_travel_both_ways_until_exit() {
        let mut input = Vec::new();
        for message in [
            Message::Request(Request::new(
                1.into(),
                "first".to_string(),
                json!({ "a": 1 }),
            )),
            Message::Notification(Notification::new("exit".to_string(), json!(null))),
            Message::Notification(Notification::new("late".to_string(), json!(null))),
        ] {
            message.write(&mut input).unwrap();
        }
        let (messages, mut inbox) = mpsc::unbounded_channel();
        read_all(&mut input.as_slice(), messages).unwrap();
        let mut methods = Vec::new();
        while let Some(message) = inbox.blocking_recv() {
            match message {
                Message::Request(it) => methods.push(it.method),
                Message::Notification(it) => methods.push(it.method),
                Message::Response(_) => {}
            }
        }
        assert_eq!(methods, ["first", "exit"]);

        let (outbox, texts) = Outbox::new();
        outbox.reply(&1.into(), &"é");
        outbox.notify("done", json!({}));
        drop(outbox);
        let mut output = Vec::new();
        write_all(texts, &mut output).unwrap();
        let mut output = output.as_slice();
        assert!(matches!(
            Message::read(&mut output).unwrap(),
            Some(Message::Response(it)) if it.response_result.as_ref().ok() == Some(&json!("é"))
        ));
        assert!(matches!(
            Message::read(&mut output).unwrap(),
            Some(Message::Notification(it)) if it.method == "done"
        ));
        assert!(Message::read(&mut output).unwrap().is_none());
    }
}
