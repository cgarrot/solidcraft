//! Voice dictation of the composer (desktop only): the microphone button runs the program that
//! `agent_dictation_command` names (`pi-voice-stt`, say). It records the microphone until it is
//! asked to stop, then prints what was said (docs/agent-chat.md, "Voice dictation").
//!
//! The program is spoken to in JSON lines, read and written on threads as for an agent
//! ([`super::process`]), so a slow program never holds a frame. Everything it prints is input:
//! a line that is not one of its four messages is ignored, and nothing here trusts a shape.

use std::path::PathBuf;
use std::sync::mpsc::TryRecvError;
use std::time::{Duration, Instant};

use serde_json::Value;

use super::AgentChat;
use super::process::{AgentProcess, FromAgent};
use crate::SolveApp;

/// The control channel's token stays with SolidCraft.
const ENV_REMOVE: &[&str] = &["SOLIDCRAFT_CONTROL_TOKEN"];
/// How long a program gets to say that it records.
const START_LIMIT: Duration = Duration::from_secs(15);
/// The longest transcript taken from one line (characters).
const MAX_TEXT: usize = 64 << 10;
/// The stderr lines of a program that ended without a word, shown at most.
const STDERR_SHOWN: usize = 3;

/// Where a dictation stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Off,
    /// The program has started and has not said that it records yet.
    Starting,
    Recording,
    /// Stopped: the transcript is being worked out.
    Transcribing,
}

impl Phase {
    pub fn id(self) -> &'static str {
        match self {
            Phase::Off => "off",
            Phase::Starting => "starting",
            Phase::Recording => "recording",
            Phase::Transcribing => "transcribing",
        }
    }
}

/// What a dictation program is to the chat: its lines come back through [`Speaker::poll`], a stop
/// line goes to it through [`Speaker::stop`], and [`Speaker::end`] ends it. The program itself is
/// an [`AgentProcess`]; a test gives one that reads a script.
pub(super) trait Speaker: Send {
    /// Everything since last time. `FromAgent::Exited` comes last, once.
    fn poll(&mut self) -> Vec<FromAgent>;
    /// Ask for the transcript.
    fn stop(&mut self);
    /// End the program and everything it started. `wait`: block until they are gone.
    fn end(&mut self, wait: bool);
}

impl Speaker for AgentProcess {
    fn poll(&mut self) -> Vec<FromAgent> {
        let mut out = Vec::new();
        loop {
            match self.from_agent.try_recv() {
                Ok(event) => out.push(event),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    // The reader is gone without a word: to the chat, the program ended.
                    out.push(FromAgent::Exited(Vec::new()));
                    break;
                }
            }
        }
        out
    }

    fn stop(&mut self) {
        self.send(&serde_json::json!({"op": "stop"}));
    }

    fn end(&mut self, wait: bool) {
        self.shutdown(wait);
    }
}

/// A dictation in progress.
pub struct Dictation {
    speaker: Box<dyn Speaker>,
    pub phase: Phase,
    /// The transcript goes as a message as soon as it is in the box.
    send_after: bool,
    started: Instant,
    /// The program said its last word (a transcript or an error): its ending says nothing more.
    answered: bool,
}

impl Dictation {
    /// End the program and everything it started. `wait`: block until they are gone (quitting).
    pub(super) fn end(&mut self, wait: bool) {
        self.speaker.end(wait);
    }
}

impl Drop for Dictation {
    fn drop(&mut self) {
        self.speaker.end(false);
    }
}

/// One message of the program.
enum Message {
    Recording,
    Transcribing,
    Text(String),
    Error(String),
}

/// The program's line, when it is one of its messages. Any other line says nothing.
fn message(line: &str) -> Option<Message> {
    let value: Value = serde_json::from_str(line.trim()).ok()?;
    let object = value.as_object()?;
    if object.get("recording").and_then(Value::as_bool) == Some(true) {
        return Some(Message::Recording);
    }
    if object.get("transcribing").and_then(Value::as_bool) == Some(true) {
        return Some(Message::Transcribing);
    }
    if let Some(text) = object.get("text").and_then(Value::as_str) {
        return Some(Message::Text(text.chars().take(MAX_TEXT).collect()));
    }
    if let Some(error) = object.get("error").and_then(Value::as_str) {
        return Some(Message::Error(error.chars().take(MAX_TEXT).collect()));
    }
    None
}

/// The program `command` runs: nothing when the command is empty.
fn program_of(command: &str) -> String {
    super::acp::split_command(command).into_iter().next().unwrap_or_default()
}

/// Whether `command` can run: an absolute path that is a file, or a program of that name on PATH
/// or in the usual command folders ([`super::discover::search_dirs`]).
fn found(command: &str) -> bool {
    let program = program_of(command);
    if program.is_empty() {
        return false;
    }
    let path = PathBuf::from(&program);
    if path.is_absolute() {
        return path.is_file();
    }
    super::discover::find_in(&program, &super::discover::search_dirs()).is_some()
}

/// [`found`], remembered for the last command asked about: the toolbar asks every frame.
pub fn available(command: &str) -> bool {
    static MEMO: std::sync::Mutex<Option<(String, bool)>> = std::sync::Mutex::new(None);
    let mut memo = MEMO.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some((asked, is_found)) = memo.as_ref()
        && asked == command
    {
        return *is_found;
    }
    let is_found = found(command);
    *memo = Some((command.to_owned(), is_found));
    is_found
}

/// Start recording: the program of `agent_dictation_command` runs and says when it records.
/// A dictation already running is an error.
pub fn start(app: &mut SolveApp, ctx: &egui::Context) -> Result<(), String> {
    let chat = &mut app.agent_chat;
    if chat.dictation.is_some() {
        return Err("a dictation is already running".into());
    }
    let command = app.preferences.agent_dictation_command.trim().to_owned();
    let program = program_of(&command);
    if program.is_empty() {
        return Err(tr!("ui.agent_chat_dictation_none").to_string());
    }
    if !available(&command) {
        return Err(tr!("ui.agent_chat_dictation_not_found", command = &program).to_string());
    }
    let argv = super::acp::split_command(&command);
    let cwd: PathBuf = super::discover::home().unwrap_or_else(std::env::temp_dir);
    let wake = ctx.clone();
    let speaker = AgentProcess::spawn(&argv, &cwd, ENV_REMOVE, move || wake.request_repaint())?;
    app.agent_chat.dictation =
        Some(Dictation { speaker: Box::new(speaker), phase: Phase::Starting, send_after: false, started: Instant::now(), answered: false });
    Ok(())
}

/// Stop recording and transcribe. `send_after`: the transcript goes as a message.
pub fn stop(chat: &mut AgentChat, send_after: bool) -> Result<(), String> {
    let Some(d) = chat.dictation.as_mut() else { return Err("no dictation is running".into()) };
    if d.phase != Phase::Transcribing {
        d.phase = Phase::Transcribing;
        d.speaker.stop();
    }
    d.send_after |= send_after;
    Ok(())
}

/// End the dictation with no transcript.
pub fn cancel(chat: &mut AgentChat) {
    chat.dictation = None;
}

/// A dictation for a test: its lines come from `speaker`, and it already records.
#[cfg(test)]
pub(super) fn recording(speaker: Box<dyn Speaker>) -> Dictation {
    Dictation { speaker, phase: Phase::Recording, send_after: false, started: Instant::now(), answered: false }
}

/// What the transcript becomes: text in the box, then a message when asked.
fn transcript(app: &mut SolveApp, ctx: &egui::Context, text: String, send_after: bool) {
    let text = text.trim();
    if text.is_empty() {
        app.agent_chat.notice(tr!("ui.agent_chat_dictation_nothing"), false);
        return;
    }
    let chat = &mut app.agent_chat;
    if !chat.input.is_empty() && !chat.input.ends_with(char::is_whitespace) {
        chat.input.push(' ');
    }
    chat.input.push_str(text);
    chat.caret_to = Some(chat.input.chars().count());
    if send_after {
        let text = std::mem::take(&mut chat.input);
        super::send(app, ctx, text);
    }
}

/// A program that ended without a word: why, from its last stderr lines when it left any.
fn ended_with(lines: &[String]) -> String {
    let mut shown: Vec<&str> = lines.iter().rev().filter(|l| !l.trim().is_empty()).take(STDERR_SHOWN).map(String::as_str).collect();
    shown.reverse();
    if shown.is_empty() {
        tr!("ui.agent_chat_dictation_ended").to_string()
    } else {
        format!("{} {}", tr!("ui.agent_chat_dictation_ended"), shown.join(" | "))
    }
}

/// Read what the program said since the last frame and act on it.
pub fn poll(app: &mut SolveApp, ctx: &egui::Context) {
    // AI features turned off: nothing keeps running.
    if !super::shown(app) {
        app.agent_chat.dictation = None;
        return;
    }
    let Some(mut d) = app.agent_chat.dictation.take() else { return };
    let events = d.speaker.poll();
    if d.phase == Phase::Starting && d.started.elapsed() > START_LIMIT {
        app.agent_chat.notice(tr!("ui.agent_chat_dictation_no_start"), true);
        return;
    }
    let mut outcome: Option<Result<String, String>> = None;
    for event in events {
        match event {
            FromAgent::Line(line) => match message(&line) {
                Some(Message::Recording) => {
                    if d.phase == Phase::Starting {
                        d.phase = Phase::Recording;
                    }
                }
                Some(Message::Transcribing) => {
                    if d.phase != Phase::Starting {
                        d.phase = Phase::Transcribing;
                    }
                }
                Some(Message::Text(text)) => {
                    d.answered = true;
                    outcome = Some(Ok(text));
                }
                Some(Message::Error(error)) => {
                    d.answered = true;
                    outcome = Some(Err(error));
                }
                None => {}
            },
            FromAgent::Exited(lines) => {
                if !d.answered {
                    outcome = Some(Err(ended_with(&lines)));
                }
            }
        }
    }
    match outcome {
        None => app.agent_chat.dictation = Some(d),
        Some(Ok(text)) => transcript(app, ctx, text, d.send_after),
        Some(Err(error)) => app.agent_chat.notice(tr!("ui.agent_chat_dictation_failed", error = &error), true),
    }
}
