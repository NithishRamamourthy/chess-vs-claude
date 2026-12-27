//! Every game you play, kept as its own PGN file: `%APPDATA%\ChessVsClaude\games\<id>.pgn`.
//! The id is the time the game started, in milliseconds.

use std::path::PathBuf;

use shakmaty::Color;

use crate::game::color_name;
use crate::pgn;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Won,
    Lost,
    Drawn,
    Unfinished,
}

/// One saved game, with what the list and Claude need to know about it.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub id: u64,
    pub text: String,
    pub outcome: Outcome,
    pub human: Color,
    pub level: String,
    pub opening: Option<String>,
    pub ending: Option<String>,
    /// Half-moves played.
    pub plies: usize,
    /// The moves without comments: "1. e4 e5 2. Nf3".
    pub moves: String,
    /// Half-moves kept from an earlier game, when this one was played on from a position in it.
    pub from_ply: Option<usize>,
    /// Mistakes Claude found in a review.
    pub mistakes: Option<String>,
}

impl Entry {
    /// Reads only the headers and the move text, so a long history loads quickly.
    pub fn from_pgn(id: u64, text: String) -> Entry {
        let (headers, body) = pgn::split(&text);
        let get = |key: &str| {
            headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v.clone())
        };
        let human = if get("HumanColor").is_some_and(|c| c.eq_ignore_ascii_case("black")) {
            Color::Black
        } else {
            Color::White
        };
        let outcome = match (get("Result").as_deref(), human) {
            (Some("1-0"), Color::White) | (Some("0-1"), Color::Black) => Outcome::Won,
            (Some("1-0" | "0-1"), _) => Outcome::Lost,
            (Some("1/2-1/2"), _) => Outcome::Drawn,
            _ => Outcome::Unfinished,
        };
        let (moves, plies) = plain_moves(&body);
        Entry {
            id,
            outcome,
            human,
            level: get("ClaudeLevel").unwrap_or_else(|| "?".into()),
            opening: get("Opening"),
            ending: get("Termination"),
            plies,
            moves,
            from_ply: get("FromPly").and_then(|p| p.parse().ok()),
            mistakes: get("ReviewMistakes").filter(|m| !m.is_empty()),
            text,
        }
    }

    pub fn date(&self) -> String {
        local_date(self.id, "%-d %b %Y")
    }

    pub fn full_moves(&self) -> usize {
        self.plies.div_ceil(2)
    }
}

/// The move text without comments and without the result, and the number of half-moves.
fn plain_moves(body: &str) -> (String, usize) {
    let mut bare = String::new();
    let mut in_comment = false;
    for c in body.chars() {
        match c {
            '{' => in_comment = true,
            '}' => {
                in_comment = false;
                bare.push(' ');
            }
            c if !in_comment => bare.push(c),
            _ => {}
        }
    }
    let mut out: Vec<&str> = Vec::new();
    let mut plies = 0;
    for tok in bare.split_whitespace() {
        if matches!(tok, "1-0" | "0-1" | "1/2-1/2" | "*") {
            break;
        }
        if tok.ends_with("...") && !out.is_empty() {
            continue; // "2..." is only written again because of a comment
        }
        if !tok.ends_with('.') {
            plies += 1;
        }
        out.push(tok);
    }
    (out.join(" "), plies)
}

/// Date of a time in milliseconds, on this computer's clock.
pub fn local_date(ms: u64, format: &str) -> String {
    use chrono::{Local, TimeZone};
    Local
        .timestamp_millis_opt(ms as i64)
        .single()
        .map(|t| t.format(format).to_string())
        .unwrap_or_default()
}

pub struct History {
    /// Where the files go; `None` keeps the games in memory only (tests).
    dir: Option<PathBuf>,
    /// Newest first.
    entries: Vec<Entry>,
    /// The last thing that went wrong with the files.
    pub error: Option<String>,
}

impl History {
    pub fn load(dir: Option<PathBuf>) -> History {
        let mut entries = Vec::new();
        let files = dir.as_ref().and_then(|d| std::fs::read_dir(d).ok());
        for path in files.into_iter().flatten().flatten().map(|f| f.path()) {
            if path.extension().is_none_or(|e| e != "pgn") {
                continue;
            }
            let id = path.file_stem().and_then(|s| s.to_str()).and_then(|s| s.parse().ok());
            if let (Some(id), Ok(text)) = (id, std::fs::read_to_string(&path)) {
                entries.push(Entry::from_pgn(id, text));
            }
        }
        entries.sort_by_key(|e| std::cmp::Reverse(e.id));
        History {
            dir,
            entries,
            error: None,
        }
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn get(&self, id: u64) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }

    /// An id for a game that starts at `ms`, not used by any other game.
    pub fn free_id(&self, mut ms: u64) -> u64 {
        while self.get(ms).is_some() {
            ms += 1;
        }
        ms
    }

    /// Add a game or replace its earlier version.
    pub fn save(&mut self, id: u64, text: String) {
        let old = self.entries.iter().position(|e| e.id == id);
        if self.error.is_none() && old.is_some_and(|i| self.entries[i].text == text) {
            return;
        }
        self.error = self
            .write(id, &text)
            .err()
            .map(|e| format!("Couldn't save the game: {e}"));
        let entry = Entry::from_pgn(id, text);
        match old {
            Some(i) => self.entries[i] = entry,
            None => {
                let at = self.entries.partition_point(|e| e.id > id);
                self.entries.insert(at, entry);
            }
        }
    }

    /// Written to a second file first, so a crash can't leave half a game behind.
    fn write(&self, id: u64, text: &str) -> std::io::Result<()> {
        let Some(d) = &self.dir else { return Ok(()) };
        std::fs::create_dir_all(d)?;
        let tmp = d.join(format!("{id}.tmp"));
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, d.join(format!("{id}.pgn")))
    }

    pub fn delete(&mut self, id: u64) -> Result<(), String> {
        if let Some(d) = &self.dir {
            match std::fs::remove_file(d.join(format!("{id}.pgn"))) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
                _ => {}
            }
        }
        self.entries.retain(|e| e.id != id);
        Ok(())
    }

    /// What Claude is told about your earlier games, leaving out the one being played.
    /// `full`: every move of the last 5 games (for chat); otherwise the openings of the last 8.
    pub fn memory(&self, current: u64, full: bool) -> String {
        let mut out = String::new();
        let games = self.entries.iter().filter(|e| e.id != current && e.plies >= 4);
        for e in games.take(if full { 5 } else { 8 }) {
            let result = match e.outcome {
                Outcome::Won => "the human won",
                Outcome::Lost => "you won",
                Outcome::Drawn => "draw",
                Outcome::Unfinished => "not finished",
            };
            let ending = match e.ending.as_deref() {
                Some(t) if t.starts_with("You resigned") => " (the human resigned)".to_string(),
                Some(t) if t.starts_with("You ran out") => " (the human ran out of time)".to_string(),
                Some(t) => format!(" ({t})"),
                None => String::new(),
            };
            let words: Vec<&str> = e.moves.split(' ').collect();
            let moves = if full || words.len() <= 18 {
                e.moves.clone()
            } else {
                format!("{} …", words[..18].join(" "))
            };
            out.push_str(&format!(
                "- {}: human played {} against you at level {}; {result}{ending} after {} moves; {}. {}: {moves}",
                e.date(),
                color_name(e.human),
                e.level,
                e.full_moves(),
                e.opening.as_deref().unwrap_or("no named opening"),
                if full { "Moves" } else { "Opening moves" },
            ));
            if let Some(m) = &e.mistakes {
                out.push_str(&format!(". Human's mistakes noted in review: {m}"));
            }
            out.push('\n');
        }
        if out.is_empty() {
            return out;
        }
        format!("Your earlier games against this same human, newest first:\n{out}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOST: &str = "[Event \"Chess vs Claude\"]\n[HumanColor \"White\"]\n[ClaudeLevel \"60\"]\n\
        [Opening \"Sicilian Defense\"]\n[Termination \"You resigned — Claude wins\"]\n\
        [ReviewMistakes \"2. d3 (too slow)\"]\n[Result \"0-1\"]\n\n\
        1. e4 c5 {[%eval 0.20] Welcome. Not 1... e5?} 2. d3 Nc6 {Fine} 3. Nf3 0-1\n";

    #[test]
    fn entry_reads_headers_and_moves() {
        let e = Entry::from_pgn(5, LOST.into());
        assert_eq!(e.outcome, Outcome::Lost);
        assert_eq!(e.moves, "1. e4 c5 2. d3 Nc6 3. Nf3");
        assert_eq!((e.plies, e.full_moves()), (5, 3));
        assert_eq!(e.opening.as_deref(), Some("Sicilian Defense"));
        let e = Entry::from_pgn(
            6,
            "[HumanColor \"Black\"]\n[Result \"*\"]\n\n1... e5 {hi} 2. Nf3 *".into(),
        );
        assert_eq!((e.moves.as_str(), e.plies), ("1... e5 2. Nf3", 2));
        assert_eq!((e.outcome, e.human), (Outcome::Unfinished, Color::Black));
    }

    #[test]
    fn games_are_kept_on_disk() {
        let dir = std::env::temp_dir().join(format!("cvc-history-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut h = History::load(Some(dir.clone()));
        assert!(h.entries().is_empty());
        h.save(10, LOST.into());
        h.save(20, "[Result \"*\"]\n\n1. d4 *\n".into());
        h.save(20, "[Result \"*\"]\n\n1. d4 d5 *\n".into());
        assert_eq!(h.error, None);
        assert_eq!(h.free_id(10), 11);
        let mut h = History::load(Some(dir.clone()));
        assert_eq!(h.entries().iter().map(|e| e.id).collect::<Vec<_>>(), vec![20, 10]);
        assert_eq!(h.get(20).unwrap().plies, 2);
        assert_eq!(h.get(10).unwrap().text, LOST);
        h.delete(10).unwrap();
        assert_eq!(History::load(Some(dir.clone())).entries().len(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn memory_leaves_out_the_current_game() {
        let mut h = History::load(None);
        h.save(10, LOST.into());
        assert_eq!(h.memory(10, false), "");
        let m = h.memory(99, true);
        assert!(m.contains("you won (the human resigned) after 3 moves; Sicilian Defense"));
        assert!(m.contains("Moves: 1. e4 c5 2. d3 Nc6 3. Nf3"));
        assert!(m.contains("2. d3 (too slow)"));
        assert!(!m.contains("Welcome"));
    }
}
