//! Settings and statistics, saved as a small text file:
//! `%APPDATA%\ChessVsClaude\settings.txt` on Windows, `~/.config/chess-vs-claude/` elsewhere.

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::level::{self, Personality};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayAs {
    White,
    Black,
    Random,
}

impl PlayAs {
    fn id(self) -> &'static str {
        match self {
            PlayAs::White => "white",
            PlayAs::Black => "black",
            PlayAs::Random => "random",
        }
    }
    fn from_id(s: &str) -> PlayAs {
        match s {
            "black" => PlayAs::Black,
            "random" => PlayAs::Random,
            _ => PlayAs::White,
        }
    }
}

/// Wins, losses and draws (from your side) at one level.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Record {
    pub wins: u32,
    pub losses: u32,
    pub draws: u32,
}

impl Record {
    pub fn games(&self) -> u32 {
        self.wins + self.losses + self.draws
    }
    /// Score in percent (a draw counts half).
    pub fn score(&self) -> f32 {
        if self.games() == 0 {
            return 0.0;
        }
        (self.wins as f32 + self.draws as f32 * 0.5) * 100.0 / self.games() as f32
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub board_theme: usize,
    pub dark_mode: bool,
    pub sound: bool,
    pub animate: bool,
    pub show_coords: bool,
    pub show_legal: bool,
    /// Draw every move White (or Black) could make as arcs on the board.
    pub all_white: bool,
    pub all_black: bool,
    /// The 3D board that can be turned.
    pub three_d: bool,
    pub show_eval_bar: bool,
    /// "auto" (by level), "" (CLI default), or a model name.
    pub model: String,
    /// Model for hints, chat and reviews: "auto" (Sonnet), "" or a model name.
    pub coach_model: String,
    // New-game choices:
    pub level: u8,
    pub personality: Personality,
    pub play_as: PlayAs,
    pub time_control: usize,
    pub claude_on_clock: bool,
    pub resume_last_game: bool,
    /// Tell Claude about your earlier games.
    pub remember_games: bool,
    /// Results by level.
    pub stats: BTreeMap<u8, Record>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            board_theme: 0,
            dark_mode: true,
            sound: true,
            animate: true,
            show_coords: true,
            show_legal: true,
            all_white: false,
            all_black: false,
            three_d: true,
            show_eval_bar: true,
            model: "auto".into(),
            coach_model: "auto".into(),
            level: level::DEFAULT_LEVEL,
            personality: Personality::Balanced,
            play_as: PlayAs::White,
            time_control: 0,
            claude_on_clock: false,
            resume_last_game: true,
            remember_games: true,
            stats: BTreeMap::new(),
        }
    }
}

fn b(v: bool) -> &'static str {
    if v { "1" } else { "0" }
}

impl Settings {
    pub fn to_text(&self) -> String {
        let mut s = String::from("# Chess vs Claude settings\n");
        let mut kv = |k: &str, v: String| s.push_str(&format!("{k}={v}\n"));
        kv("board_theme", self.board_theme.to_string());
        kv("dark_mode", b(self.dark_mode).into());
        kv("sound", b(self.sound).into());
        kv("animate", b(self.animate).into());
        kv("show_coords", b(self.show_coords).into());
        kv("show_legal", b(self.show_legal).into());
        kv("all_white", b(self.all_white).into());
        kv("all_black", b(self.all_black).into());
        kv("three_d", b(self.three_d).into());
        kv("show_eval_bar", b(self.show_eval_bar).into());
        kv("model", self.model.clone());
        kv("coach_model", self.coach_model.clone());
        kv("level", self.level.to_string());
        kv("personality", self.personality.id().into());
        kv("play_as", self.play_as.id().into());
        kv("time_control", self.time_control.to_string());
        kv("claude_on_clock", b(self.claude_on_clock).into());
        kv("resume_last_game", b(self.resume_last_game).into());
        kv("remember_games", b(self.remember_games).into());
        for (lvl, r) in &self.stats {
            kv(&format!("stats.{lvl}"), format!("{},{},{}", r.wins, r.losses, r.draws));
        }
        s
    }

    pub fn from_text(text: &str) -> Settings {
        let mut s = Settings::default();
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            let flag = v == "1" || v.eq_ignore_ascii_case("true");
            match k {
                "board_theme" => s.board_theme = v.parse().unwrap_or(0),
                "dark_mode" => s.dark_mode = flag,
                "sound" => s.sound = flag,
                "animate" => s.animate = flag,
                "show_coords" => s.show_coords = flag,
                "show_legal" => s.show_legal = flag,
                "all_white" => s.all_white = flag,
                "all_black" => s.all_black = flag,
                "three_d" => s.three_d = flag,
                "show_eval_bar" => s.show_eval_bar = flag,
                "model" => s.model = v.to_string(),
                "coach_model" => s.coach_model = v.to_string(),
                "level" => s.level = level::clamp_level(v.parse().unwrap_or(level::DEFAULT_LEVEL as i64)),
                "personality" => s.personality = Personality::from_id(v),
                "play_as" => s.play_as = PlayAs::from_id(v),
                "time_control" => s.time_control = v.parse().unwrap_or(0),
                "claude_on_clock" => s.claude_on_clock = flag,
                "resume_last_game" => s.resume_last_game = flag,
                "remember_games" => s.remember_games = flag,
                _ => {
                    if let Some(lvl) = k.strip_prefix("stats.") {
                        let nums: Vec<u32> = v.split(',').filter_map(|n| n.trim().parse().ok()).collect();
                        if let (Ok(lvl), [w, l, d]) = (lvl.parse::<i64>(), nums.as_slice()) {
                            s.stats.insert(
                                level::clamp_level(lvl),
                                Record {
                                    wins: *w,
                                    losses: *l,
                                    draws: *d,
                                },
                            );
                        }
                    }
                }
            }
        }
        s
    }

    pub fn load() -> Settings {
        dir()
            .and_then(|d| std::fs::read_to_string(d.join("settings.txt")).ok())
            .map(|t| Settings::from_text(&t))
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        let d = dir().ok_or("no settings folder")?;
        std::fs::create_dir_all(&d).map_err(|e| e.to_string())?;
        std::fs::write(d.join("settings.txt"), self.to_text()).map_err(|e| e.to_string())
    }
}

/// Where settings, stats and the last game are kept.
pub fn dir() -> Option<PathBuf> {
    if cfg!(windows) {
        std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("ChessVsClaude"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .map(|c| c.join("chess-vs-claude"))
    }
}

/// Where "Save PGN" puts files when there is no file dialog.
pub fn games_dir() -> Option<PathBuf> {
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
    let docs = PathBuf::from(home).join("Documents");
    let base = if docs.is_dir() {
        docs
    } else {
        docs.parent()?.to_path_buf()
    };
    Some(base.join("Chess vs Claude"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip() {
        let mut s = Settings::default();
        s.board_theme = 3;
        s.dark_mode = false;
        s.remember_games = false;
        s.all_black = true;
        s.three_d = false;
        s.model = "".into();
        s.level = 85;
        s.personality = Personality::Rival;
        s.play_as = PlayAs::Random;
        s.time_control = 4;
        s.stats.insert(
            85,
            Record {
                wins: 2,
                losses: 5,
                draws: 1,
            },
        );
        s.stats.insert(
            5,
            Record {
                wins: 9,
                losses: 0,
                draws: 0,
            },
        );
        let back = Settings::from_text(&s.to_text());
        assert_eq!(back, s);
    }

    #[test]
    fn bad_values_fall_back_to_defaults() {
        let s = Settings::from_text("level=abc\nlevel=33\nnonsense\nstats.x=1,2\nstats.10=1,2\nplay_as=???");
        assert_eq!(s.level, 35);
        assert!(s.stats.is_empty());
        assert_eq!(s.play_as, PlayAs::White);
    }

    #[test]
    fn record_score() {
        let r = Record {
            wins: 1,
            losses: 1,
            draws: 2,
        };
        assert_eq!(r.games(), 4);
        assert!((r.score() - 50.0).abs() < 1e-6);
        assert_eq!(Record::default().score(), 0.0);
    }
}
