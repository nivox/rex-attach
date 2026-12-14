//! Configurable local actions. Input remains a byte stream; unbound terminal keys
//! and bracketed pastes are forwarded unchanged, including fragmented sequences.
use crate::action::Action;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf};

pub fn defaults() -> Value {
    json!({"shortcuts": {
        "browser": {
            "up":"client.browser.up", "k":"client.browser.up", "down":"client.browser.down", "j":"client.browser.down",
            "left":"client.browser.left", "h":"client.browser.left", "right":"client.browser.right", "l":"client.browser.right",
            "enter":"client.browser.choose", "esc":"client.browser.exit", "q":"client.browser.exit", "ctrl+c":"client.browser.exit",
            "?":"client.shortcuts", "p":"client.browser.toggle_preview", "c":"client.create", "x":"client.close", "r":"client.rename", "ctrl+r":"session.refresh"
        },
        "terminal": {
            "ctrl+b>ctrl+shift+'":"pane.split.down", "ctrl+b>ctrl+shift+5":"pane.split.right",
            "ctrl+b>\"":"pane.split.down", "ctrl+b>%":"pane.split.right",
            "ctrl+b>?":"client.shortcuts", "ctrl+b>o":"pane.focus_next", "ctrl+b>c":"client.tab.new", "ctrl+b>n":"client.tab.next",
            "ctrl+b>p":"client.tab.previous", "ctrl+b>d":"client.detach", "ctrl+b>ctrl+b":"client.send_prefix"
        }
    }})
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Up,
    Down,
    Left,
    Right,
    Enter,
    Esc,
    Tab,
    Space,
    Char(char),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Chord {
    key: Key,
    mods: u8,
}

#[derive(Clone, Default)]
pub struct Bindings {
    chords: Vec<(Vec<Chord>, Action)>,
    pub display: Vec<(String, Action)>,
}
pub struct Config {
    pub inherit_theme: bool,
    pub clipboard: bool,
    pub title: bool,
    pub preview_layout: crate::browser::PreviewLayout,
    pub browser: Bindings,
    pub terminal: Bindings,
}
impl Bindings {
    pub fn shortcut(&self, action: &str) -> String {
        let keys: Vec<_> = self
            .display
            .iter()
            .filter(|(_, a)| a == action)
            .map(|(key, _)| {
                key.split('>')
                    .map(|chord| {
                        if chord.contains('+') {
                            chord
                                .split('+')
                                .map(|part| match part {
                                    "ctrl" => "Ctrl".into(),
                                    "alt" => "Alt".into(),
                                    "shift" => "Shift".into(),
                                    other => other.to_uppercase(),
                                })
                                .collect::<Vec<_>>()
                                .join("-")
                        } else {
                            chord.to_owned()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect();
        if keys.is_empty() {
            "unbound".into()
        } else {
            keys.join(" / ")
        }
    }
}
impl Config {
    pub fn load() -> Result<Self> {
        let path = path()?;
        let value = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text)
                .with_context(|| format!("parsing {}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Value::Null,
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        Self::parse(value).with_context(|| format!("invalid configuration in {}", path.display()))
    }
    pub(crate) fn parse(value: Value) -> Result<Self> {
        ensure!(
            value.is_null() || value.is_object(),
            "config must be an object"
        );
        if let Some(shortcuts) = value.get("shortcuts") {
            ensure!(shortcuts.is_object(), "shortcuts must be an object");
            for key in shortcuts.as_object().unwrap().keys() {
                ensure!(
                    matches!(key.as_str(), "browser" | "terminal"),
                    "unknown shortcuts section: {key}"
                );
            }
        }
        Ok(Self {
            inherit_theme: value
                .get("inherit_theme")
                .map(|value| {
                    value
                        .as_bool()
                        .context("inherit_theme must be true or false")
                })
                .transpose()?
                .unwrap_or(true),
            clipboard: value
                .get("clipboard")
                .map(|value| value.as_bool().context("clipboard must be true or false"))
                .transpose()?
                .unwrap_or(true),
            title: value
                .get("title")
                .map(|value| value.as_bool().context("title must be true or false"))
                .transpose()?
                .unwrap_or(true),
            preview_layout: value
                .get("preview_layout")
                .cloned()
                .map(serde_json::from_value)
                .transpose()
                .context("preview_layout must be column or row")?
                .unwrap_or_default(),
            browser: build("browser", &value)?,
            terminal: build("terminal", &value)?,
        })
    }
}
fn build(section: &str, value: &Value) -> Result<Bindings> {
    let default = defaults();

    let mut map: BTreeMap<String, Value> = default["shortcuts"][section]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    if let Some(overrides) = value.get("shortcuts").and_then(|v| v.get(section)) {
        for (key, action) in overrides
            .as_object()
            .context("shortcut section must be an object")?
        {
            map.insert(key.clone(), action.clone());
        }
    }
    let mut bindings = BTreeMap::new();
    let mut display = Vec::new();
    for (key, action) in map {
        let chords = parse_chords(&key).with_context(|| format!("shortcut {key:?}"))?;
        if action.is_null() {
            continue;
        }
        let action = action
            .as_str()
            .context("shortcut action must be a string or null")?;
        let action: Action = action.parse()?;
        ensure!(
            action.allowed(section == "terminal"),
            "unsupported {section} action: {action}"
        );
        display.push((key.clone(), action));
        if let Some(old) = bindings.insert(chords, action) {
            ensure!(old == action, "conflicting shortcut encodings for {key}");
        }
    }
    Ok(Bindings {
        chords: bindings.into_iter().collect(),
        display,
    })
}
pub fn path() -> Result<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_DIR")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()))
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .context("HOME or XDG_CONFIG_DIR must be set")?;
    Ok(base.join("rex-attach/config.json"))
}
fn parse_chords(key: &str) -> Result<Vec<Chord>> {
    key.split('>')
        .map(|part| parse_chord(part.trim()))
        .collect()
}
fn parse_chord(key: &str) -> Result<Chord> {
    if let Some(named) = named_key(key) {
        return Ok(Chord {
            key: named,
            mods: 0,
        });
    }
    if key.chars().count() == 1 {
        return Ok(Chord {
            key: Key::Char(key.chars().next().unwrap()),
            mods: 0,
        });
    }
    modified_key(key)
}
fn named_key(key: &str) -> Option<Key> {
    match key.to_ascii_lowercase().as_str() {
        "up" => Some(Key::Up),
        "down" => Some(Key::Down),
        "right" => Some(Key::Right),
        "left" => Some(Key::Left),
        "enter" => Some(Key::Enter),
        "esc" | "escape" => Some(Key::Esc),
        "tab" => Some(Key::Tab),
        "space" => Some(Key::Space),
        _ => None,
    }
}
fn modified_key(key: &str) -> Result<Chord> {
    let mut ctrl = false;
    let mut shift = false;
    let mut alt = false;
    let parts: Vec<_> = key.split('+').collect();
    for modifier in &parts[..parts.len() - 1] {
        match modifier.to_ascii_lowercase().as_str() {
            "ctrl" => ctrl = true,
            "shift" => shift = true,
            "alt" => alt = true,
            _ => bail!("unknown modifier {modifier}"),
        }
    }
    let letter = parts.last().unwrap();
    ensure!(letter.chars().count() == 1, "unknown key {key}");
    let c = letter.chars().next().unwrap();
    let mods = u8::from(shift) + 2 * u8::from(alt) + 4 * u8::from(ctrl);
    Ok(Chord {
        key: Key::Char(c.to_ascii_lowercase()),
        mods,
    })
}

#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    Raw(Vec<u8>),
    Action(Action, Vec<u8>),
    Mouse(crate::mouse::Mouse),
    /// Outer terminal focus report (DECSET 1004): `true` for focus-in.
    Focus(bool),
}
impl Event {
    pub fn bytes(self) -> Vec<u8> {
        match self {
            Self::Raw(b) | Self::Action(_, b) => b,
            // Mouse input belongs to the screen where it was received.
            Self::Mouse(_) => vec![],
            // Focus belongs to the outer terminal that reported it.
            Self::Focus(_) => vec![],
        }
    }
}
pub fn first_token(bytes: &[u8]) -> &[u8] {
    &bytes[..token_len(bytes).unwrap_or(bytes.len())]
}

pub struct Matcher {
    bindings: Bindings,
    buffer: Vec<u8>,
    pending_steps: Vec<Vec<Chord>>,
    pending_raw: Vec<u8>,
    paste: bool,
    discard_mouse: bool,
}
impl Matcher {
    pub fn new(bindings: &Bindings) -> Self {
        Self {
            bindings: bindings.clone(),
            buffer: vec![],
            pending_steps: vec![],
            pending_raw: vec![],
            paste: false,
            discard_mouse: false,
        }
    }
    pub fn remaining(&mut self) -> Vec<u8> {
        self.pending_steps.clear();
        let mut rest = std::mem::take(&mut self.pending_raw);
        if self.buffer.starts_with(b"\x1b[<") || self.buffer.starts_with(b"\x1b[M") {
            self.buffer.clear();
        }
        rest.append(&mut self.buffer);
        rest
    }
    pub fn delay(&self) -> std::time::Duration {
        std::time::Duration::from_millis(if self.buffer.is_empty() { 1000 } else { 80 })
    }
    pub fn waiting(&self) -> bool {
        !self.buffer.is_empty() || !self.pending_raw.is_empty()
    }
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Event> {
        self.buffer.extend_from_slice(bytes);
        let mut events = vec![];
        if self.discard_mouse {
            if let Some(end) = self.buffer.iter().position(|b| (0x40..=0x7e).contains(b)) {
                self.buffer.drain(..=end);
                self.discard_mouse = false;
            } else {
                self.buffer.clear();
                return events;
            }
        }
        while let Some(n) = token_len(&self.buffer) {
            let token: Vec<_> = self.buffer.drain(..n).collect();
            if token == b"\x1b[200~" {
                self.flush(&mut events);
                self.paste = true;
            }
            if self.paste {
                if token == b"\x1b[201~" {
                    self.paste = false;
                }
                events.push(Event::Raw(token));
                continue;
            }
            if let Some(focused) = focus_report(&token) {
                // Focus changes do not interrupt a pending chord.
                events.push(Event::Focus(focused));
                continue;
            }
            if token.starts_with(b"\x1b[<") || token.starts_with(b"\x1b[M") {
                self.flush(&mut events);
                if let Some(mouse) = crate::mouse::Mouse::parse(&token) {
                    events.push(Event::Mouse(mouse));
                }
                continue;
            }
            self.push_token(token, &mut events);
        }
        if !self.paste && self.buffer.starts_with(b"\x1b[<") && self.buffer.len() > 64 {
            self.buffer.clear();
            self.discard_mouse = true;
        }
        events
    }
    fn push_token(&mut self, token: Vec<u8>, events: &mut Vec<Event>) {
        match decode_token(&token) {
            Token::IgnoreInChord => {
                if self.pending_steps.is_empty() {
                    events.push(Event::Raw(token));
                } else {
                    self.pending_raw.extend_from_slice(&token);
                }
            }
            Token::Chords(candidates) => {
                self.pending_steps.push(candidates);
                self.pending_raw.extend_from_slice(&token);
                let exact = self
                    .bindings
                    .chords
                    .iter()
                    .find(|(chords, _)| chords_match(chords, &self.pending_steps));
                let longer = self.bindings.chords.iter().any(|(chords, _)| {
                    chords.len() > self.pending_steps.len()
                        && chords_match(&chords[..self.pending_steps.len()], &self.pending_steps)
                });
                if !longer {
                    if let Some((_, action)) = exact {
                        self.pending_steps.clear();
                        events.push(Event::Action(
                            *action,
                            std::mem::take(&mut self.pending_raw),
                        ));
                    } else {
                        self.flush(events);
                    }
                }
            }
            Token::Other => {
                self.pending_raw.extend_from_slice(&token);
                self.flush(events);
            }
        }
    }
    fn flush(&mut self, events: &mut Vec<Event>) {
        self.pending_steps.clear();
        if !self.pending_raw.is_empty() {
            events.push(Event::Raw(std::mem::take(&mut self.pending_raw)));
        }
    }
    pub fn timeout(&mut self) -> Vec<Event> {
        // Keep a partial report isolated even if its next fragment arrives late.
        if self.buffer.starts_with(b"\x1b[<") || self.buffer.starts_with(b"\x1b[M") {
            let mut events = vec![];
            self.flush(&mut events);
            return events;
        }
        let mut events = vec![];
        if self.buffer == b"\x1b" {
            let esc = std::mem::take(&mut self.buffer);
            self.push_token(esc, &mut events);
            self.flush(&mut events);
            return events;
        }
        self.pending_raw.append(&mut self.buffer);
        self.flush(&mut events);
        events
    }
}

enum Token {
    IgnoreInChord,
    Chords(Vec<Chord>),
    Other,
}

fn chords_match(binding: &[Chord], steps: &[Vec<Chord>]) -> bool {
    binding.len() == steps.len()
        && binding
            .iter()
            .zip(steps)
            .all(|(expected, candidates)| candidates.contains(expected))
}

fn decode_token(token: &[u8]) -> Token {
    if token.starts_with(b"\x1b[") && token.len() >= 3 {
        return decode_csi(token);
    }
    if token.starts_with(b"\x1bO") && token.len() == 3 {
        return arrow_key(token[2])
            .map(|key| Token::Chords(vec![Chord { key, mods: 0 }]))
            .unwrap_or(Token::Other);
    }
    if token.len() == 2 && token[0] == 27 {
        let b = token[1];
        if (1..=26).contains(&b) {
            return Token::Chords(vec![Chord {
                key: Key::Char((b + 96) as char),
                mods: 6,
            }]);
        }
        if (0x20..=0x7e).contains(&b) {
            let c = b as char;
            let mut out = vec![Chord {
                key: Key::Char(c),
                mods: 2,
            }];
            if c.is_ascii_uppercase() {
                out.push(Chord {
                    key: Key::Char(c.to_ascii_lowercase()),
                    mods: 3,
                });
            }
            return Token::Chords(out);
        }
        return Token::Other;
    }
    if token.len() == 1 {
        let b = token[0];
        let chord = match b {
            9 => Chord {
                key: Key::Tab,
                mods: 0,
            },
            10 | 13 => Chord {
                key: Key::Enter,
                mods: 0,
            },
            27 => Chord {
                key: Key::Esc,
                mods: 0,
            },
            32 => Chord {
                key: Key::Space,
                mods: 0,
            },
            1..=26 => Chord {
                key: Key::Char((b + 96) as char),
                mods: 4,
            },
            _ if b < 128 => Chord {
                key: Key::Char(b as char),
                mods: 0,
            },
            _ => return Token::Other,
        };
        return Token::Chords(vec![chord]);
    }
    if let Ok(s) = std::str::from_utf8(token)
        && s.chars().count() == 1
    {
        return Token::Chords(vec![Chord {
            key: Key::Char(s.chars().next().unwrap()),
            mods: 0,
        }]);
    }
    Token::Other
}

fn arrow_key(final_byte: u8) -> Option<Key> {
    match final_byte {
        b'A' => Some(Key::Up),
        b'B' => Some(Key::Down),
        b'C' => Some(Key::Right),
        b'D' => Some(Key::Left),
        _ => None,
    }
}

fn decode_csi(token: &[u8]) -> Token {
    let final_byte = *token.last().unwrap();
    let body = match std::str::from_utf8(&token[2..token.len() - 1]) {
        Ok(s) => s,
        Err(_) => return Token::Other,
    };
    if let Some(key) = arrow_key(final_byte) {
        if body.is_empty() {
            return Token::Chords(vec![Chord { key, mods: 0 }]);
        }
        let Some((mods, event)) = parse_mods_event(body.split(';').nth(1).unwrap_or("1")) else {
            return Token::Other;
        };
        if event == 3 {
            return Token::IgnoreInChord;
        }
        return mods
            .map(|m| Token::Chords(vec![Chord { key, mods: m }]))
            .unwrap_or(Token::Other);
    }
    if final_byte == b'~' {
        let mut parts = body.split(';');
        if parts.next() == Some("27")
            && let (Some(mods_s), Some(cp_s)) = (parts.next(), parts.next())
            && let (Some((mods, event)), Ok(cp)) = (parse_mods_event(mods_s), cp_s.parse::<u32>())
        {
            if event == 3 {
                return Token::IgnoreInChord;
            }
            if let (Some(m), Some(c)) = (mods, char::from_u32(cp)) {
                return csi_u_chords(c, None, None, m);
            }
        }
        return Token::Other;
    }
    if final_byte != b'u' {
        return Token::Other;
    }
    let mut parts = body.split(';');
    let mut key_parts = parts.next().unwrap_or("").split(':');
    let Ok(cp) = key_parts.next().unwrap_or("").parse::<u32>() else {
        return Token::Other;
    };
    if (57441..=57454).contains(&cp) {
        return Token::IgnoreInChord;
    }
    let shifted_cp = key_parts
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .and_then(char::from_u32);
    let mods_part = parts.next().unwrap_or("1");
    let Some((mods, event)) = parse_mods_event(mods_part) else {
        return Token::Other;
    };
    if event == 3 {
        return Token::IgnoreInChord;
    }
    let Some(m) = mods else {
        return Token::Other;
    };
    let text_char = parts.next().and_then(|s| {
        let mut cps = s.split(':').filter(|p| !p.is_empty());
        let first = cps.next()?.parse::<u32>().ok()?;
        if cps.next().is_some() {
            return None;
        }
        char::from_u32(first)
    });
    let Some(c) = char::from_u32(cp) else {
        return Token::Other;
    };
    csi_u_chords(c, shifted_cp, text_char, m)
}

fn parse_mods_event(part: &str) -> Option<(Option<u8>, u8)> {
    let mut sub = part.split(':');
    let raw_mods = if part.is_empty() {
        1
    } else {
        sub.next()?.parse::<u32>().ok()?
    };
    let event = match sub.next() {
        Some(e) if !e.is_empty() => e.parse::<u8>().ok()?,
        _ => 1,
    };
    let bits = raw_mods.saturating_sub(1);
    let mods = if (bits & 0x38) != 0 {
        None
    } else {
        Some((bits & 0x07) as u8)
    };
    Some((mods, event))
}

fn csi_u_chords(c: char, shifted: Option<char>, text: Option<char>, mods: u8) -> Token {
    if mods == 0 {
        let key = match c as u32 {
            27 => Key::Esc,
            13 => Key::Enter,
            9 => Key::Tab,
            32 => Key::Space,
            _ => Key::Char(c),
        };
        return Token::Chords(vec![Chord { key, mods: 0 }]);
    }
    let mut out = vec![Chord {
        key: Key::Char(c.to_ascii_lowercase()),
        mods,
    }];
    if mods == 1 {
        for sym in [shifted, text, (!c.is_ascii_lowercase()).then_some(c)]
            .into_iter()
            .flatten()
        {
            out.push(Chord {
                key: Key::Char(sym),
                mods: 0,
            });
        }
    }
    Token::Chords(out)
}
fn focus_report(token: &[u8]) -> Option<bool> {
    match token {
        b"\x1b[I" => Some(true),
        b"\x1b[O" => Some(false),
        _ => None,
    }
}

fn token_len(bytes: &[u8]) -> Option<usize> {
    let &first = bytes.first()?;
    if first == 27 {
        let &second = bytes.get(1)?;
        if second == b'[' {
            if bytes.get(2) == Some(&b'M') {
                return (bytes.len() >= 6).then_some(6);
            }
            return bytes
                .iter()
                .enumerate()
                .skip(2)
                .find(|(_, b)| (0x40..=0x7e).contains(*b))
                .map(|(i, _)| i + 1);
        }
        if second == b'O' {
            return (bytes.len() >= 3).then_some(3);
        }
        return Some(2);
    }
    let n = if first < 128 {
        1
    } else if first < 224 {
        2
    } else if first < 240 {
        3
    } else {
        4
    };
    (bytes.len() >= n).then_some(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mouse_reports_are_atomic_and_never_match_keyboard_shortcuts() {
        let config = Config::parse(Value::Null).unwrap();
        for report in [b"\x1b[<0;120;37M".as_slice(), b"\x1b[M qq"] {
            for split in 1..report.len() {
                let mut keys = Matcher::new(&config.browser);
                assert!(keys.feed(&report[..split]).is_empty());
                if split >= 3 {
                    assert!(keys.timeout().is_empty());
                }
                assert!(matches!(
                    keys.feed(&report[split..]).as_slice(),
                    [Event::Mouse(_)]
                ));
            }
        }
        let mut keys = Matcher::new(&config.browser);
        assert!(keys.feed(b"\x1b[<0;").is_empty());
        assert!(keys.remaining().is_empty());
        let mut report = b"\x1b[<".to_vec();
        report.extend(vec![b'1'; 100]);
        assert!(keys.feed(&report).is_empty());
        assert!(keys.buffer.is_empty());
        assert!(keys.feed(b"23;1;1M").is_empty());
        assert!(matches!(keys.feed(b"q").as_slice(), [Event::Action(_, _)]));
        let mut keys = Matcher::new(&config.terminal);
        let paste = b"\x1b[200~\x1b[<0;1;1M\x1b[201~";
        let events = keys.feed(paste);
        assert!(events.iter().all(|e| matches!(e, Event::Raw(_))));
        assert_eq!(
            events
                .into_iter()
                .flat_map(Event::bytes)
                .collect::<Vec<_>>(),
            paste
        );
    }

    #[test]
    fn browser_quits_with_q_and_terminal_uses_one_prefix() {
        let config = Config::parse(Value::Null).unwrap();
        assert_eq!(
            Matcher::new(&config.browser).feed(b"q"),
            vec![Event::Action("client.browser.exit".into(), b"q".to_vec())]
        );
        assert_eq!(
            Matcher::new(&config.terminal).feed(b"\x1dd"),
            vec![Event::Raw(vec![0x1d]), Event::Raw(b"d".to_vec())]
        );
        assert_eq!(config.terminal.shortcut("client.detach"), "Ctrl-B d");
        assert_eq!(config.terminal.shortcut("client.shortcuts"), "Ctrl-B ?");
        assert!(
            Config::parse(
                json!({"shortcuts":{"terminal":{"ctrl+]>ctrl+]":"client.send_detach_prefix"}}})
            )
            .is_err()
        );
    }
    #[test]
    fn config_overrides_unbinds_and_rejects_invalid_actions() {
        assert_eq!(
            Config::parse(json!({"preview_layout":"row"}))
                .unwrap()
                .preview_layout,
            crate::browser::PreviewLayout::Row
        );
        assert_eq!(
            Config::parse(json!({"preview_layout":"column"}))
                .unwrap()
                .preview_layout,
            crate::browser::PreviewLayout::Column
        );
        for value in [Value::Null, json!({})] {
            assert_eq!(
                Config::parse(value).unwrap().preview_layout,
                crate::browser::PreviewLayout::Row
            );
        }
        for invalid in [json!("bottom"), json!(false), Value::Null] {
            assert!(Config::parse(json!({"preview_layout":invalid})).is_err());
        }
        let config =
            Config::parse(json!({"shortcuts":{"browser":{"r":null,"z":"client.rename"}}})).unwrap();
        assert!(
            config
                .browser
                .display
                .contains(&("z".into(), "client.rename".into()))
        );
        assert!(!config.browser.display.iter().any(|(key, _)| key == "r"));
        let mut m = Matcher::new(&config.browser);
        assert_eq!(
            m.feed(b"rz"),
            vec![
                Event::Raw(b"r".to_vec()),
                Event::Action("client.rename".into(), b"z".to_vec())
            ]
        );
        assert!(Config::parse(json!({"shortcuts":{"terminal":{"x":"pane.close"}}})).is_err());
        assert!(Config::parse(json!({"shortcuts":{"browser":{"badkey":"client.close"}}})).is_err());
    }
    #[test]
    fn focus_reports_are_events_and_keep_pending_chords() {
        let config = Config::parse(Value::Null).unwrap();
        let mut m = Matcher::new(&config.terminal);
        assert_eq!(
            m.feed(b"a\x1b[I"),
            vec![Event::Raw(b"a".to_vec()), Event::Focus(true)]
        );
        assert_eq!(m.feed(b"\x02\x1b[O"), vec![Event::Focus(false)]);
        assert_eq!(
            m.feed(b"d"),
            vec![Event::Action("client.detach".into(), b"\x02d".to_vec())]
        );
        assert!(m.feed(b"\x1b[").is_empty());
        assert_eq!(m.feed(b"I"), vec![Event::Focus(true)]);
        assert_eq!(
            m.feed(b"\x1b[200~\x1b[I\x1b[201~"),
            vec![
                Event::Raw(b"\x1b[200~".to_vec()),
                Event::Raw(b"\x1b[I".to_vec()),
                Event::Raw(b"\x1b[201~".to_vec())
            ]
        );
    }
    #[test]
    fn fragmented_prefixes_modified_keys_and_passthrough() {
        let config = Config::parse(Value::Null).unwrap();
        let mut m = Matcher::new(&config.terminal);
        assert!(m.feed(b"\x02\x1b[53;").is_empty());
        assert_eq!(
            m.feed(b"6u"),
            vec![Event::Action(
                "pane.split.right".into(),
                b"\x02\x1b[53;6u".to_vec()
            )]
        );
        assert_eq!(m.feed(b"\x02z"), vec![Event::Raw(b"\x02z".to_vec())]);
        assert!(m.feed(b"\x02").is_empty());
        assert_eq!(m.timeout(), vec![Event::Raw(vec![2])]);
        assert_eq!(m.feed(b"\x1b[A"), vec![Event::Raw(b"\x1b[A".to_vec())]);
    }
    #[test]
    fn paste_does_not_invoke_actions_and_escape_waits() {
        let config = Config::parse(Value::Null).unwrap();
        let mut m = Matcher::new(&config.browser);
        let events = m.feed(b"\x1b[200~cxr\x1b[201~");
        assert!(events.iter().all(|e| matches!(e, Event::Raw(_))));
        assert!(m.feed(b"\x1b").is_empty());
        assert!(matches!(&m.timeout()[0],Event::Action(a,_) if a=="client.browser.exit"));
    }

    #[test]
    fn clipboard_and_title_config_defaults_and_validation() {
        let default = Config::parse(json!({})).unwrap();
        assert!(default.clipboard);
        assert!(default.title);
        let disabled = Config::parse(json!({"clipboard": false, "title": false})).unwrap();
        assert!(!disabled.clipboard);
        assert!(!disabled.title);
        assert!(Config::parse(json!({"clipboard": "false"})).is_err());
        assert!(Config::parse(json!({"title": "false"})).is_err());
    }

    #[test]
    fn kitty_keyboard_protocol_chords_and_releases() {
        let config = Config::parse(Value::Null).unwrap();
        let mut m = Matcher::new(&config.terminal);

        // REPORT_EVENTS + modifier-only release between Ctrl+B and d
        assert_eq!(
            m.feed(b"\x1b[98;5:1u\x1b[98;5:3u\x1b[57442;1:3u\x1b[100;1:1u"),
            vec![Event::Action(
                "client.detach".into(),
                b"\x1b[98;5:1u\x1b[98;5:3u\x1b[57442;1:3u\x1b[100;1:1u".to_vec()
            )]
        );

        // Failed chord with intervening release preserves all raw bytes in order
        assert_eq!(
            m.feed(b"\x1b[98;5:1u\x1b[98;5:3u\x1b[122;1:1u"),
            vec![Event::Raw(
                b"\x1b[98;5:1u\x1b[98;5:3u\x1b[122;1:1u".to_vec()
            )]
        );

        // Idle key-release and idle modifier-only key pass through immediately
        assert_eq!(
            m.feed(b"\x1b[115;3:3u"),
            vec![Event::Raw(b"\x1b[115;3:3u".to_vec())]
        );
        assert_eq!(
            m.feed(b"\x1b[57442;5u"),
            vec![Event::Raw(b"\x1b[57442;5u".to_vec())]
        );

        // REPORT_ALTERNATES / REPORT_ASSOCIATED shifted symbols
        assert_eq!(
            m.feed(b"\x1b[98;5u\x1b[47:63;2;63u"),
            vec![Event::Action(
                "client.shortcuts".into(),
                b"\x1b[98;5u\x1b[47:63;2;63u".to_vec()
            )]
        );
        assert_eq!(
            m.feed(b"\x1b[98;5u\x1b[39:34;2;34u"),
            vec![Event::Action(
                "pane.split.down".into(),
                b"\x1b[98;5u\x1b[39:34;2;34u".to_vec()
            )]
        );
        assert_eq!(
            m.feed(b"\x1b[98;5u\x1b[53:37;2;37u"),
            vec![Event::Action(
                "pane.split.right".into(),
                b"\x1b[98;5u\x1b[53:37;2;37u".to_vec()
            )]
        );

        // Lock modifier bits (NumLock=128, CapsLock=64) are ignored
        assert_eq!(
            m.feed(b"\x1b[98;133u\x1b[100;129u"),
            vec![Event::Action(
                "client.detach".into(),
                b"\x1b[98;133u\x1b[100;129u".to_vec()
            )]
        );

        // Super/Hyper/Meta modifiers (mods & 0x38 != 0) do NOT match ctrl+b
        assert_eq!(
            m.feed(b"\x1b[98;13u"),
            vec![Event::Raw(b"\x1b[98;13u".to_vec())]
        );

        // Browser named keys in Kitty mode
        let mut bm = Matcher::new(&config.browser);
        assert_eq!(
            bm.feed(b"\x1b[27u"),
            vec![Event::Action(
                "client.browser.exit".into(),
                b"\x1b[27u".to_vec()
            )]
        );
        assert_eq!(
            bm.feed(b"\x1b[13u"),
            vec![Event::Action(
                "client.browser.choose".into(),
                b"\x1b[13u".to_vec()
            )]
        );
    }
}
