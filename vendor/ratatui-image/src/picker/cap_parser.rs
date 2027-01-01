//! Terminal stdio query parser module.

use std::fmt::Write;

use crate::{FontSize, protocol::tmux_start_escape_end};

pub(crate) struct Parser {
    data: String,
    sequence: ResponseParseState,
}

enum ResponseParseState {
    Unknown,
    CSIResponse,
    OSCResponse,
    KittyResponse,
}

#[derive(Debug, PartialEq, Clone)]
pub(crate) enum Response {
    Kitty,
    Sixel,
    CellSize(FontSize),
    Status,
}

impl Parser {
    pub fn new() -> Self {
        Parser { data: String::new(), sequence: ResponseParseState::Unknown }
    }

    /// Several control sequences at once. `graphics` asks for kitty and sixel support.
    pub fn query(is_tmux: bool, graphics: bool) -> String {
        let (start, escape, end) = tmux_start_escape_end(is_tmux);
        let mut buf = String::from(start);
        if graphics {
            // Kitty graphics, then Device Attributes Report 1 (sixel support).
            write!(buf, "{escape}_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA{escape}\\{escape}[c").unwrap();
        }
        // Font size in pixels. End with Device Status Report, implemented by all terminals, ensure that
        // there is some response and we don't hang reading forever.
        write!(buf, "{escape}[16t{escape}[5n{end}").unwrap();
        buf
    }

    pub fn push(&mut self, next: char) -> Vec<Response> {
        match self.sequence {
            ResponseParseState::Unknown => {
                match (&self.data[..], next) {
                    (_, '\x1b') => {
                        // If the current sequence hasn't been identified yet, start a new one on Esc.
                        return self.restart();
                    }
                    ("_Gi=31", ';') => {
                        self.sequence = ResponseParseState::KittyResponse;
                    }
                    ("[", _) => {
                        self.sequence = ResponseParseState::CSIResponse;
                    }
                    ("]", _) => {
                        self.sequence = ResponseParseState::OSCResponse;
                    }
                    _ => {}
                };
                self.data.push(next);
            }
            ResponseParseState::CSIResponse => {
                if self.data == "[0" && next == 'n' {
                    self.restart();
                    return vec![Response::Status];
                }
                match next {
                    'c' if self.data.starts_with("[?") => {
                        let sixel = self.data[2..].split(';').any(|cap| cap == "4");
                        self.restart();
                        return if sixel { vec![Response::Sixel] } else { vec![] };
                    }
                    't' => {
                        let mut cell_size = vec![];
                        let inner: Vec<&str> = self.data.split(';').collect();
                        if let [_, h, w] = inner[..]
                            && let (Ok(h), Ok(w)) = (h.parse::<u16>(), w.parse::<u16>())
                            && w > 0
                            && h > 0
                        {
                            cell_size.push(Response::CellSize(FontSize::new(w, h)));
                        }
                        self.restart();
                        return cell_size;
                    }
                    // A cursor position, or an unfinished sequence: give up?
                    'R' | '\x1b' => return self.restart(),
                    _ => self.data.push(next),
                };
            }
            // Nothing asked for answers with one.
            ResponseParseState::OSCResponse => {
                self.data.push(next);
                if next == '\u{7}' || self.data.ends_with("\x1b\\") {
                    return self.restart();
                }
            }
            ResponseParseState::KittyResponse => match next {
                '\\' => {
                    let supported = self.data == "_Gi=31;OK\x1b";
                    self.restart();
                    return if supported { vec![Response::Kitty] } else { vec![] };
                }
                _ => self.data.push(next),
            },
        };
        vec![]
    }

    fn restart(&mut self) -> Vec<Response> {
        self.data = String::new();
        self.sequence = ResponseParseState::Unknown;
        vec![]
    }
}
