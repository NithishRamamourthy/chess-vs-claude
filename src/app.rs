//! The window: board, side panel, dialogs, and the glue to Claude.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, FontFamily, FontId, Layout, Pos2, Rect, RichText, Sense, Stroke, UiBuilder, Vec2,
};
use shakmaty::fen::Fen;
use shakmaty::{Board, CastlingMode, Chess, Color, File, Move, Piece, Position, Rank, Role, Square};

use crate::ai::{self, ClaudeMove, Hint, Review, ReviewKind};
use crate::board3d::{self, V3, View};
use crate::checker;
use crate::claude;
use crate::clock::{self, Clock, TIME_CONTROLS};
use crate::game::{self, Eval, Game, GameEnd, color_name, fen, game_result, targets, uci_squares};
use crate::history::{self, History, Outcome};
use crate::level::{self, Personality};
use crate::openings::{self, Opening};
use crate::pgn;
use crate::reach::{self, Reach};
use crate::settings::{self, PlayAs, Record, Settings};
use crate::sound::{self, Sound};

pub struct BoardTheme {
    pub name: &'static str,
    pub light: Color32,
    pub dark: Color32,
}

pub const BOARD_THEMES: &[BoardTheme] = &[
    BoardTheme {
        name: "Classic wood",
        light: Color32::from_rgb(240, 217, 181),
        dark: Color32::from_rgb(181, 136, 99),
    },
    BoardTheme {
        name: "Tournament green",
        light: Color32::from_rgb(238, 238, 210),
        dark: Color32::from_rgb(118, 150, 86),
    },
    BoardTheme {
        name: "Ice blue",
        light: Color32::from_rgb(222, 227, 230),
        dark: Color32::from_rgb(140, 162, 173),
    },
    BoardTheme {
        name: "Slate grey",
        light: Color32::from_rgb(214, 214, 214),
        dark: Color32::from_rgb(128, 128, 128),
    },
    BoardTheme {
        name: "Lavender",
        light: Color32::from_rgb(232, 222, 246),
        dark: Color32::from_rgb(150, 125, 182),
    },
    BoardTheme {
        name: "Coral",
        light: Color32::from_rgb(245, 226, 213),
        dark: Color32::from_rgb(196, 118, 98),
    },
    BoardTheme {
        name: "Midnight",
        light: Color32::from_rgb(150, 160, 175),
        dark: Color32::from_rgb(70, 82, 104),
    },
];

const SELECTED: Color32 = Color32::from_rgba_unmultiplied_const(20, 110, 40, 110);
const LAST_MOVE: Color32 = Color32::from_rgba_unmultiplied_const(205, 210, 60, 120);
const TARGET: Color32 = Color32::from_rgba_unmultiplied_const(20, 90, 30, 110);
const CHECK: Color32 = Color32::from_rgba_unmultiplied_const(220, 30, 30, 160);
const HINT: Color32 = Color32::from_rgba_unmultiplied_const(40, 130, 230, 190);
const RED: Color32 = Color32::from_rgb(220, 80, 80);
const AMBER: Color32 = Color32::from_rgb(210, 150, 40);
const GREEN: Color32 = Color32::from_rgb(90, 180, 100);

const MOVE_MODELS: &[(&str, &str)] = &[
    ("auto", "Auto (by difficulty)"),
    ("", "CLI default"),
    ("haiku", "Haiku"),
    ("sonnet", "Sonnet 5.6"),
    ("opus", "Opus 5.6"),
];
const COACH_MODELS: &[(&str, &str)] = &[
    ("auto", "Auto (Sonnet 5.6)"),
    ("", "CLI default"),
    ("haiku", "Haiku"),
    ("sonnet", "Sonnet 5.6"),
    ("opus", "Opus 5.6"),
];

const NOT_SAVED: (u64, usize, bool, bool) = (u64::MAX, 0, false, false);
const ANIM_SECS: f32 = 0.18;

/// A request running on a background thread.
struct Pending<T> {
    rx: Receiver<T>,
    started: Instant,
    cancel: Arc<AtomicBool>,
    game_id: u64,
}

impl<T> Pending<T> {
    fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum CoachKind {
    Hint,
    Chat,
    Review,
}

enum CoachOut {
    Hint(Result<Hint, String>),
    Chat(Result<String, String>),
    Review(Result<Review, String>),
}

struct Anim {
    piece: Piece,
    from: Square,
    to: Square,
    start: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tab {
    Game,
    History,
    Chat,
    Review,
    Stats,
    Settings,
}

pub struct Editor {
    pub board: Board,
    pub turn: Color,
    /// Piece to place; `None` = eraser.
    pub brush: Option<Piece>,
    pub play_as: Color,
    pub fen_text: String,
    pub fen_error: Option<String>,
}

impl Editor {
    fn from_position(pos: &Chess, human: Color) -> Self {
        let mut e = Editor {
            board: pos.board().clone(),
            turn: pos.turn(),
            brush: Some(Piece {
                color: Color::White,
                role: Role::Queen,
            }),
            play_as: human,
            fen_text: String::new(),
            fen_error: None,
        };
        e.fen_text = e.fen();
        e
    }

    fn fen(&self) -> String {
        format!(
            "{} {} KQkq - 0 1",
            self.board,
            if self.turn == Color::White { "w" } else { "b" }
        )
    }

    fn click(&mut self, sq: Square) {
        match self.brush {
            Some(p) if self.board.piece_at(sq) == Some(p) => {
                self.board.discard_piece_at(sq);
            }
            Some(p) => {
                if p.role == Role::King {
                    // Only one king per side: move it.
                    if let Some(k) = self.board.king_of(p.color) {
                        self.board.discard_piece_at(k);
                    }
                }
                self.board.set_piece_at(sq, p);
            }
            None => {
                self.board.discard_piece_at(sq);
            }
        }
        self.fen_text = self.fen();
        self.fen_error = None;
    }
}

/// Turn the editor's board into a playable position, or explain what's wrong with it.
/// Castling rights are given where the king and rook are still on their squares.
pub fn editor_position(board: &Board, turn: Color) -> Result<Chess, String> {
    let fen_str = format!("{board} {} KQkq - 0 1", if turn == Color::White { "w" } else { "b" });
    let fen: Fen = fen_str.parse().map_err(|e| format!("{e}"))?;
    let pos: Chess = fen
        .into_position(CastlingMode::Standard)
        .or_else(|e| e.ignore_invalid_castling_rights())
        .or_else(|e| e.ignore_too_much_material())
        .or_else(|e| e.ignore_impossible_check())
        .map_err(|e| explain_position_error(&e.to_string()))?;
    if pos.is_checkmate() || pos.is_stalemate() {
        return Err("This position is already checkmate or stalemate.".into());
    }
    if pos.is_insufficient_material() {
        return Err("Neither side has enough material to checkmate.".into());
    }
    Ok(pos)
}

fn explain_position_error(e: &str) -> String {
    let lower = e.to_ascii_lowercase();
    if lower.contains("king") && lower.contains("missing") || lower.contains("no king") {
        "Each side needs exactly one king.".into()
    } else if lower.contains("opposite check") {
        "The side that isn't moving is in check, which can't happen.".into()
    } else if lower.contains("pawn") && lower.contains("back") {
        "Pawns can't stand on the first or last rank.".into()
    } else {
        format!("That position isn't legal: {e}")
    }
}

pub struct ChessApp {
    pub settings: Settings,
    saved_settings: String,
    persist: bool,

    pub game: Game,
    pub human: Color,
    pub level: u8,
    pub personality: Personality,

    pub selected: Option<Square>,
    pub promotion: Option<Vec<Move>>,
    drag_from: Option<Square>,
    /// Every move of the sides switched on, for the position in the key.
    reach: Vec<Reach>,
    reach_key: (String, bool, bool),
    /// The move being pointed at in the side panel's list.
    list_peek: Option<(Square, Square)>,
    /// How the 3D board is turned, where it's turning to, and whose side it last faced.
    view3d: View,
    view_goal: Option<(f32, f32, f32)>,
    view_side: Option<Color>,
    pub flipped: bool,
    /// Position being viewed (index into `game.positions`); `None` = live.
    pub view: Option<usize>,
    anim: Option<Anim>,

    pub history: History,
    /// This game's id in the history: when it started, in milliseconds.
    pub started: u64,
    /// Not in the history (a pasted or deleted game) until another move is played.
    pub unsaved: bool,
    /// A finished game opened from the history: undo starts a new game instead of changing it.
    reopened: bool,
    /// Mistakes from Claude's review, kept with the game.
    mistakes: String,
    /// Half-moves kept from an earlier game, when this one was played on from a position in it.
    from_ply: Option<usize>,
    /// Reviews from this session, so going back to a game shows its review again.
    reviews: HashMap<u64, Review>,
    confirm_delete: Option<u64>,

    pub game_id: u64,
    move_job: Option<Pending<Result<ClaudeMove, String>>>,
    coach_job: Option<(CoachKind, Pending<CoachOut>)>,
    claude_error: Option<String>,
    coach_error: Option<String>,
    note: Option<String>,
    last_raw: String,
    claude_comment: String,
    /// Claude's latest evaluation and the number of moves played when it was given.
    pub eval: Option<(Eval, usize)>,
    pub hint: Option<Hint>,
    pub chat: Vec<(String, String)>,
    chat_pending: Option<String>,
    chat_input: String,
    pub review: Option<Review>,

    pub clock: Option<Clock>,
    clock_snaps: Vec<[Duration; 2]>,

    pub tab: Tab,
    show_new_game: bool,
    pub editor: Option<Editor>,
    paste: Option<(String, Option<String>)>,
    confirm_reset_stats: bool,
    toast: Option<(String, Instant)>,

    pub stats_recorded: bool,
    banner_dismissed: bool,
    claude_path: Option<PathBuf>,
    opening: Option<Opening>,
    opening_key: (u64, usize),
    autosave_key: (u64, usize, bool, bool),
    applied_dark: Option<bool>,
}

impl ChessApp {
    /// The app as started by the user: settings from disk, last game resumed.
    pub fn new() -> Self {
        let settings = Settings::load();
        let mut app = Self::with_settings(settings, true);
        app.claude_path = claude::find_claude();
        std::thread::spawn(openings::warm_up);
        // Start with a fresh game using the saved new-game choices (side, clock), unless an
        // unfinished game is resumed below.
        app.history = History::load(settings::dir().map(|d| d.join("games")));
        app.new_game();
        if let Some(path) = settings::dir().map(|d| d.join("last-game.pgn")) {
            if let Ok(text) = std::fs::read_to_string(&path) {
                // Versions before 0.3 kept only this one game: when it was last written is the best date for it.
                let written = std::fs::metadata(&path)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or_else(now_ms, |d| d.as_millis() as u64);
                app.restore_last_game(&text, written);
            }
        }
        app
    }

    /// Resume the game left over from last time, and make sure it is in the history.
    fn restore_last_game(&mut self, text: &str, written: u64) {
        let Ok(p) = pgn::parse(text) else { return };
        if p.game.moves.is_empty() {
            return;
        }
        let known = p.header("GameId").and_then(|v| v.parse().ok());
        let id = known.unwrap_or_else(|| self.history.free_id(written));
        // A result can also be written only in the headers (you resigned, or time ran out).
        let finished = !pgn::is_playable(&p.game) || p.header("Result").is_some_and(|r| r != "*");
        let resume = self.settings.resume_last_game && !finished;
        if resume || known.is_none() {
            self.load_saved(p, id);
            self.save_history();
        }
        if resume {
            self.toast("Resumed your last game.");
        } else {
            self.new_game();
        }
    }

    /// For tests: no disk access, no CLI lookup.
    pub fn with_settings(settings: Settings, persist: bool) -> Self {
        let human = match settings.play_as {
            PlayAs::Black => Color::Black,
            _ => Color::White,
        };
        Self {
            saved_settings: settings.to_text(),
            level: settings.level,
            personality: settings.personality,
            settings,
            persist,
            game: Game::default(),
            human,
            selected: None,
            promotion: None,
            drag_from: None,
            reach: Vec::new(),
            reach_key: Default::default(),
            list_peek: None,
            view3d: View {
                az: 0.0,
                tilt: board3d::TILT,
                zoom: 1.0,
            },
            view_goal: None,
            view_side: None,
            flipped: false,
            view: None,
            anim: None,
            history: History::load(None),
            started: now_ms(),
            unsaved: false,
            reopened: false,
            mistakes: String::new(),
            from_ply: None,
            reviews: HashMap::new(),
            confirm_delete: None,
            game_id: 0,
            move_job: None,
            coach_job: None,
            claude_error: None,
            coach_error: None,
            note: None,
            last_raw: String::new(),
            claude_comment: String::new(),
            eval: None,
            hint: None,
            chat: Vec::new(),
            chat_pending: None,
            chat_input: String::new(),
            review: None,
            clock: None,
            clock_snaps: Vec::new(),
            tab: Tab::Game,
            show_new_game: false,
            editor: None,
            paste: None,
            confirm_reset_stats: false,
            toast: None,
            stats_recorded: false,
            banner_dismissed: false,
            claude_path: None,
            opening: None,
            opening_key: (u64::MAX, 0),
            autosave_key: NOT_SAVED,
            applied_dark: None,
        }
    }

    fn toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
    }

    // -----------------------------------------------------------------------
    // Game flow
    // -----------------------------------------------------------------------

    /// Stop pending Claude requests (this also kills the CLI processes).
    fn cancel_claude(&mut self) {
        if let Some(p) = self.move_job.take() {
            p.cancel();
        }
        if let Some((_, p)) = self.coach_job.take() {
            p.cancel();
        }
        self.chat_pending = None;
        self.game_id += 1;
    }

    /// Start a new game from `start`, with the new-game settings.
    pub fn start_game(&mut self, start: Chess, human: Color) {
        self.save_history();
        self.cancel_claude();
        self.game = Game::from_position(start);
        self.human = human;
        self.level = self.settings.level;
        self.personality = self.settings.personality;
        self.reset_ui_state();
        self.started = self.history.free_id(now_ms());
        self.unsaved = false;
        let tc = TIME_CONTROLS
            .get(self.settings.time_control)
            .copied()
            .unwrap_or(TIME_CONTROLS[0]);
        self.clock = (tc.minutes > 0).then(|| {
            Clock::new(
                tc,
                if self.settings.claude_on_clock {
                    None
                } else {
                    Some(!human)
                },
            )
        });
        self.stats_recorded = self.game.result.is_some();
    }

    fn reset_ui_state(&mut self) {
        self.selected = None;
        self.promotion = None;
        self.drag_from = None;
        self.view = None;
        self.anim = None;
        self.claude_error = None;
        self.coach_error = None;
        self.note = None;
        self.last_raw.clear();
        self.claude_comment.clear();
        self.eval = None;
        self.hint = None;
        self.chat.clear();
        self.chat_pending = None;
        self.review = None;
        self.mistakes.clear();
        self.reopened = false;
        self.from_ply = None;
        self.clock = None;
        self.clock_snaps.clear();
        self.banner_dismissed = false;
        self.flipped = false;
    }

    pub fn new_game(&mut self) {
        let human = match self.settings.play_as {
            PlayAs::White => Color::White,
            PlayAs::Black => Color::Black,
            PlayAs::Random => {
                if level::time_seed() % 2 == 0 {
                    Color::White
                } else {
                    Color::Black
                }
            }
        };
        self.start_game(Chess::default(), human);
    }

    /// Play a legal move (either side).
    pub fn play(&mut self, m: Move, comment: Option<String>) {
        let now = Instant::now();
        let before = self.game.pos().clone();
        let mover = before.turn();
        let (from, to) = uci_squares(&m);
        let piece = from.and_then(|f| before.board().piece_at(f));
        if let Some(c) = &mut self.clock {
            self.clock_snaps.push(c.snapshot(now));
            c.moved(mover, now);
        }
        let capture = m.is_capture();
        self.game.play(m, comment);
        if self.game.pos().turn() != self.human {
            // you made this move
            self.unsaved = false;
        }
        self.selected = None;
        self.drag_from = None;
        self.view = None;
        self.hint = None;
        self.anim = match (piece, from, self.settings.animate) {
            (Some(piece), Some(from), true) => Some(Anim {
                piece,
                from,
                to,
                start: now,
            }),
            _ => None,
        };
        if self.game.result.is_some() {
            self.on_game_over();
        } else if self.settings.sound {
            sound::play(if self.game.pos().is_check() {
                Sound::Check
            } else if capture {
                Sound::Capture
            } else {
                Sound::Move
            });
        }
    }

    fn on_game_over(&mut self) {
        if let Some(c) = &mut self.clock {
            c.stop(Instant::now());
        }
        if let Some(p) = self.move_job.take() {
            p.cancel();
        }
        self.banner_dismissed = false;
        self.record_result();
        if self.settings.sound {
            sound::play(Sound::GameEnd);
        }
    }

    /// Count the finished game in the stats (once per game).
    fn record_result(&mut self) {
        if self.stats_recorded {
            return;
        }
        let Some(end) = &self.game.result else { return };
        let r = self.settings.stats.entry(self.level).or_default();
        match end.winner {
            Some(c) if c == self.human => r.wins += 1,
            Some(_) => r.losses += 1,
            None => r.draws += 1,
        }
        self.stats_recorded = true;
    }

    pub fn resign(&mut self) {
        if self.game.result.is_some() {
            return;
        }
        self.cancel_claude();
        self.game.result = Some(GameEnd::new("You resigned — Claude wins", Some(!self.human)));
        self.on_game_over();
    }

    /// Take back moves until it is your turn again.
    pub fn undo(&mut self) {
        if self.reopened {
            // Leave the finished game in the history as it was; playing on makes a new one.
            self.reopened = false;
            self.started = self.history.free_id(now_ms());
            self.unsaved = true;
            self.mistakes.clear();
        }
        if let Some(p) = self.move_job.take() {
            p.cancel();
        }
        if let Some((kind, p)) = self.coach_job.take() {
            if kind == CoachKind::Hint {
                p.cancel();
            } else {
                self.coach_job = Some((kind, p));
            }
        }
        self.game_id += 1;
        self.claude_error = None;
        self.claude_comment.clear();
        self.note = None;
        self.selected = None;
        self.promotion = None;
        self.view = None;
        self.anim = None;
        self.hint = None;
        while self.game.pop().is_some() {
            if self.game.pos().turn() == self.human {
                break;
            }
        }
        self.game.result = game_result(self.game.pos(), &self.game.positions);
        if self.eval.is_some_and(|(_, ply)| ply > self.game.moves.len()) {
            self.eval = None;
        }
        let n = self.game.moves.len();
        if let Some(c) = &mut self.clock {
            if let Some(snap) = self.clock_snaps.get(n).copied() {
                c.restore(snap, self.game.pos().turn(), n > 0, Instant::now());
            }
            self.clock_snaps.truncate(n);
        }
    }

    /// Whether the position on the board can be played on from: an earlier one, or the last one of a
    /// game that was resigned or lost on time.
    pub fn can_play_from_here(&self) -> bool {
        !self.is_live() || (self.game.result.is_some() && game_result(self.game.pos(), &self.game.positions).is_none())
    }

    /// Play on from an earlier position. It becomes a game of its own, so the one you were looking
    /// at stays as it is.
    pub fn play_from(&mut self, idx: usize) {
        self.save_history();
        self.cancel_claude();
        let kept = !self.unsaved;
        let (flipped, clock, mut snaps) = (self.flipped, self.clock.take(), std::mem::take(&mut self.clock_snaps));
        self.reset_ui_state();
        self.flipped = flipped;
        while self.game.moves.len() > idx {
            self.game.pop();
        }
        let n = self.game.moves.len();
        self.game.result = game_result(self.game.pos(), &self.game.positions);
        self.started = self.history.free_id(now_ms());
        self.unsaved = true;
        self.stats_recorded = true; // a second try doesn't count in the stats
        self.from_ply = (n > 0).then_some(n);
        self.restore_last_words();
        self.clock = clock.map(|mut c| {
            if let Some(snap) = snaps.get(n).copied() {
                c.restore(snap, self.game.pos().turn(), n > 0, Instant::now());
            }
            c
        });
        snaps.truncate(n);
        self.clock_snaps = snaps;
        self.tab = Tab::Game;
        self.toast(if kept {
            "Playing from here. The original game is still in History."
        } else {
            "Playing from here."
        });
    }

    /// Show what Claude last said and thought in the moves on the board.
    fn restore_last_words(&mut self) {
        let moves = &self.game.moves;
        self.claude_comment = moves.iter().rev().find_map(|m| m.comment.clone()).unwrap_or_default();
        self.eval = moves
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, m)| m.eval.map(|e| (e, i + 1)));
    }

    pub fn claude_to_move(&self) -> bool {
        self.game.result.is_none() && self.game.pos().turn() != self.human && self.editor.is_none()
    }

    pub fn is_live(&self) -> bool {
        self.view.is_none_or(|v| v >= self.game.moves.len())
    }

    fn start_claude(&mut self, ctx: &egui::Context) {
        let Some(path) = self.claude_path.clone() else {
            self.claude_error = Some(
                "The `claude` command was not found. Install Claude Code and make sure \
                 `claude` works in a terminal, then press Retry."
                    .into(),
            );
            return;
        };
        let plan = level::plan(self.level);
        let req = ai::request_for(&plan, &self.settings.model);
        let pos = self.game.pos().clone();
        let legal: Vec<Move> = pos.legal_moves().into_iter().collect();
        let movetext = self.game.movetext();
        let personality = self.personality;
        let memory = self.memory(false);
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let mut checked = match plan.check {
                Some(c) => checker::check(&pos, c, &worker_cancel),
                None => Vec::new(),
            };
            checked.truncate(12);
            let allowed = if checked.is_empty() {
                level::allowed_moves(&legal, &plan, level::time_seed())
            } else {
                checked.iter().map(|c| c.mv).collect()
            };
            let spec = ai::MoveSpec {
                pos: &pos,
                movetext: &movetext,
                plan: &plan,
                personality,
                allowed: &allowed,
                checked: &checked,
                memory: &memory,
            };
            let result = ai::think(&path, &req, &spec, &worker_cancel);
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        self.move_job = Some(Pending {
            rx,
            started: Instant::now(),
            cancel,
            game_id: self.game_id,
        });
        self.claude_error = None;
    }

    fn start_coach(
        &mut self,
        ctx: &egui::Context,
        kind: CoachKind,
        work: impl FnOnce(&PathBuf, &AtomicBool) -> CoachOut + Send + 'static,
    ) {
        let Some(path) = self.claude_path.clone() else {
            self.coach_error = Some("The `claude` command was not found. Install Claude Code first.".into());
            return;
        };
        if let Some((_, p)) = self.coach_job.take() {
            p.cancel();
        }
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let out = work(&path, &worker_cancel);
            let _ = tx.send(out);
            ctx.request_repaint();
        });
        self.coach_error = None;
        self.coach_job = Some((
            kind,
            Pending {
                rx,
                started: Instant::now(),
                cancel,
                game_id: self.game_id,
            },
        ));
    }

    fn ask_hint(&mut self, ctx: &egui::Context) {
        let req = ai::coach_request(&self.settings.coach_model);
        let pos = self.game.pos().clone();
        let movetext = self.game.movetext();
        let opening = self.opening.as_ref().map(|o| o.name.clone());
        let at = self.game.moves.len();
        self.hint = None;
        self.start_coach(ctx, CoachKind::Hint, move |path, cancel| {
            CoachOut::Hint(ai::hint(path, &req, &pos, &movetext, opening.as_deref(), at, cancel))
        });
    }

    fn send_chat(&mut self, ctx: &egui::Context) {
        let q = self.chat_input.trim().to_string();
        if q.is_empty() {
            return;
        }
        self.chat_input.clear();
        let req = ai::coach_request(&self.settings.coach_model);
        let prompt = ai::chat_prompt(
            self.game.pos(),
            &self.game.movetext(),
            self.opening.as_ref().map(|o| o.name.as_str()),
            !self.human,
            self.personality,
            &self.memory(true),
            &self.chat,
            &q,
        );
        self.chat_pending = Some(q);
        self.start_coach(ctx, CoachKind::Chat, move |path, cancel| {
            CoachOut::Chat(ai::ask(path, &prompt, &req, cancel).map(|s| s.trim().to_string()))
        });
    }

    fn ask_review(&mut self, ctx: &egui::Context) {
        let req = ai::coach_request(&self.settings.coach_model);
        let prompt = ai::review_prompt(&self.pgn_text(), self.human);
        let start_ply = self.game.start_ply();
        let sans = self.game.sans();
        self.review = None;
        self.start_coach(ctx, CoachKind::Review, move |path, cancel| {
            CoachOut::Review(ai::ask(path, &prompt, &req, cancel).map(|raw| ai::parse_review(&raw, start_ply, &sans)))
        });
    }

    fn poll_claude(&mut self) {
        if let Some(job) = &self.move_job {
            if let Ok(result) = job.rx.try_recv() {
                let fresh = job.game_id == self.game_id;
                self.move_job = None;
                if fresh {
                    match result {
                        Ok(cm) => {
                            self.claude_comment = cm.comment.clone();
                            self.last_raw = cm.raw;
                            self.note = cm.note;
                            let comment = (!cm.comment.is_empty()).then_some(cm.comment);
                            self.play(cm.mv, comment);
                            if let Some(e) = cm.eval {
                                self.eval = Some((e, self.game.moves.len()));
                                if let Some(m) = self.game.moves.last_mut() {
                                    m.eval = Some(e);
                                }
                            }
                        }
                        Err(e) if e == claude::CANCELLED => {}
                        Err(e) => self.claude_error = Some(e),
                    }
                }
            }
        }
        if let Some((kind, job)) = &self.coach_job {
            if let Ok(out) = job.rx.try_recv() {
                let (kind, fresh) = (*kind, job.game_id == self.game_id);
                self.coach_job = None;
                if !fresh {
                    return;
                }
                let mut ok = true;
                match out {
                    CoachOut::Hint(Ok(h)) => {
                        if h.at_ply == self.game.moves.len() {
                            if let Some(e) = h.eval {
                                self.eval = Some((e, h.at_ply));
                            }
                            self.hint = Some(h);
                        }
                    }
                    CoachOut::Chat(Ok(a)) => {
                        let q = self.chat_pending.take().unwrap_or_default();
                        self.chat.push((q, a));
                    }
                    CoachOut::Review(Ok(r)) => {
                        let found: Vec<String> = r
                            .items
                            .iter()
                            .filter(|i| i.kind == ReviewKind::Mistake)
                            .map(|i| format!("{} ({})", i.label, i.text))
                            .collect();
                        self.mistakes = found.join("; ");
                        self.reviews.insert(self.started, r.clone());
                        self.review = Some(r);
                        self.autosave_key = NOT_SAVED;
                    }
                    CoachOut::Hint(Err(e)) | CoachOut::Review(Err(e)) => {
                        ok = false;
                        if e != claude::CANCELLED {
                            self.coach_error = Some(e);
                        }
                    }
                    CoachOut::Chat(Err(e)) => {
                        ok = false;
                        let q = self.chat_pending.take().unwrap_or_default();
                        if e != claude::CANCELLED {
                            self.chat.push((q, format!("(Couldn't get an answer: {e})")));
                        }
                    }
                }
                let _ = kind;
                if ok && self.settings.sound {
                    sound::play(Sound::Notify);
                }
            }
        }
    }

    fn check_clock(&mut self) {
        let Some(c) = &self.clock else { return };
        if self.game.result.is_some() {
            return;
        }
        let Some(side) = c.flagged(Instant::now()) else { return };
        let other = !side;
        let other_can_mate = !self.game.pos().has_insufficient_material(other);
        let who = if side == self.human { "You" } else { "Claude" };
        self.game.result = Some(if other_can_mate {
            let winner = if other == self.human { "you win" } else { "Claude wins" };
            GameEnd::new(format!("{who} ran out of time — {winner}"), Some(other))
        } else {
            GameEnd::new(format!("{who} ran out of time — draw (no mating material left)"), None)
        });
        if let Some(p) = self.move_job.take() {
            p.cancel();
        }
        self.on_game_over();
    }

    /// Try to complete a move from `from` to `to` for the human. Returns true if a move was
    /// played or a promotion choice opened.
    fn try_complete(&mut self, from: Square, to: Square) -> bool {
        let candidates: Vec<Move> = self
            .game
            .pos()
            .legal_moves()
            .iter()
            .filter(|m| m.from() == Some(from) && targets(m).contains(&to))
            .copied()
            .collect();
        match candidates.len() {
            0 => false,
            1 => {
                self.play(candidates[0], None);
                true
            }
            _ => {
                // Several moves to the same square: a promotion choice.
                self.promotion = Some(candidates);
                true
            }
        }
    }

    fn can_move_now(&self) -> bool {
        self.game.result.is_none()
            && self.game.pos().turn() == self.human
            && self.promotion.is_none()
            && self.is_live()
            && self.editor.is_none()
    }

    pub fn human_click(&mut self, sq: Square) {
        if !self.can_move_now() {
            return;
        }
        if let Some(from) = self.selected {
            if self.try_complete(from, sq) {
                return;
            }
        }
        // (Re)select one of our own pieces.
        match self.game.pos().board().piece_at(sq) {
            Some(p) if p.color == self.human && self.selected != Some(sq) => self.selected = Some(sq),
            _ => self.selected = None,
        }
    }

    pub fn human_drag(&mut self, from: Square, to: Square) {
        if !self.can_move_now() || from == to {
            return;
        }
        if !self.try_complete(from, to) {
            self.selected = Some(from);
        }
    }

    // -----------------------------------------------------------------------
    // Replay
    // -----------------------------------------------------------------------

    pub fn view_index(&self) -> usize {
        self.view.unwrap_or(self.game.moves.len()).min(self.game.moves.len())
    }

    pub fn go_to(&mut self, idx: usize) {
        self.selected = None;
        self.anim = None;
        self.view = if idx >= self.game.moves.len() { None } else { Some(idx) };
    }

    pub fn step(&mut self, delta: i64) {
        let cur = self.view_index() as i64;
        let target = (cur + delta).clamp(0, self.game.moves.len() as i64) as usize;
        self.go_to(target);
    }

    fn shown_position(&self) -> &Chess {
        &self.game.positions[self.view_index()]
    }

    // -----------------------------------------------------------------------
    // PGN
    // -----------------------------------------------------------------------

    fn claude_label(&self) -> String {
        format!("Claude (level {}, {})", self.level, self.personality.name())
    }

    pub fn pgn_text(&self) -> String {
        pgn::write(&self.game, &self.pgn_headers())
    }

    /// The PGN kept in the app's own folder, with what it needs to carry the game on.
    fn saved_text(&self) -> String {
        let mut headers = self.pgn_headers();
        headers.push(("GameId", self.started.to_string()));
        headers.push(("Counted", u8::from(self.stats_recorded).to_string()));
        if self.unsaved {
            headers.push(("Unsaved", "1".into()));
        }
        if let Some(n) = self.from_ply {
            headers.push(("FromPly", n.to_string()));
        }
        if !self.mistakes.is_empty() {
            headers.push(("ReviewMistakes", self.mistakes.clone()));
        }
        pgn::write(&self.game, &headers)
    }

    fn pgn_headers(&self) -> Vec<(&'static str, String)> {
        let (white, black) = if self.human == Color::White {
            ("You".to_string(), self.claude_label())
        } else {
            (self.claude_label(), "You".to_string())
        };
        let mut headers = vec![
            ("Event", "Chess vs Claude".to_string()),
            ("Site", "Chess vs Claude desktop app".to_string()),
            ("Date", history::local_date(self.started, "%Y.%m.%d")),
            ("Round", "-".to_string()),
            ("White", white),
            ("Black", black),
            ("HumanColor", color_name(self.human).to_string()),
            ("ClaudeLevel", self.level.to_string()),
            ("ClaudePersonality", self.personality.id().to_string()),
        ];
        if let Some(o) = &self.opening {
            headers.push(("ECO", o.eco.clone()));
            headers.push(("Opening", o.name.clone()));
        }
        if let Some(end) = &self.game.result {
            headers.push(("Termination", end.text.clone()));
        }
        headers
    }

    /// Replace the current game with one read from PGN.
    pub fn load_parsed(&mut self, p: pgn::Parsed, toast: bool) {
        self.save_history();
        self.cancel_claude();
        let human = match p.header("HumanColor").map(str::to_ascii_lowercase).as_deref() {
            Some("white") => Color::White,
            Some("black") => Color::Black,
            _ => {
                let claude_black = p
                    .header("Black")
                    .is_some_and(|b| b.to_ascii_lowercase().starts_with("claude"));
                let claude_white = p
                    .header("White")
                    .is_some_and(|w| w.to_ascii_lowercase().starts_with("claude"));
                if claude_white && !claude_black {
                    Color::Black
                } else if claude_black {
                    Color::White
                } else if self.settings.play_as == PlayAs::Black {
                    Color::Black
                } else {
                    Color::White
                }
            }
        };
        self.level = p
            .header("ClaudeLevel")
            .and_then(|l| l.parse::<i64>().ok())
            .map(level::clamp_level)
            .unwrap_or(self.settings.level);
        self.personality = p
            .header("ClaudePersonality")
            .map(Personality::from_id)
            .unwrap_or(self.settings.personality);
        let termination = p.header("Termination").unwrap_or("Game over").to_string();
        let file_result = p.headers.iter().find(|(k, _)| k == "Result").map(|(_, v)| v.clone());
        let mut game = p.game;
        if game.result.is_none() {
            // A result written in the file (e.g. a resignation) that the moves don't show.
            if let Some(r) = file_result.as_deref() {
                let text = termination;
                game.result = match r {
                    "1-0" => Some(GameEnd::new(text, Some(Color::White))),
                    "0-1" => Some(GameEnd::new(text, Some(Color::Black))),
                    "1/2-1/2" => Some(GameEnd::new(text, None)),
                    _ => None,
                };
            }
        }
        self.game = game;
        self.human = human;
        self.reset_ui_state();
        self.started = self.history.free_id(now_ms());
        self.unsaved = true;
        self.flipped = false;
        self.stats_recorded = true; // loaded games don't count; an unfinished one counts when it ends
        if self.game.result.is_none() {
            self.stats_recorded = false;
        }
        self.restore_last_words();
        if toast {
            let msg = if self.game.result.is_some() {
                "Game loaded. Use ◀ ▶ or the arrow keys to step through it."
            } else {
                "Game loaded. You can carry on playing from here."
            };
            self.toast(msg);
        }
    }

    /// Load a game the app saved itself, keeping its place in the history.
    fn load_saved(&mut self, p: pgn::Parsed, id: u64) {
        let counted = p.header("Counted") == Some("1");
        let unsaved = p.header("Unsaved") == Some("1");
        let from_ply = p.header("FromPly").and_then(|v| v.parse().ok());
        let mistakes = p.header("ReviewMistakes").unwrap_or_default().to_string();
        self.load_parsed(p, false);
        self.started = id;
        self.unsaved = unsaved;
        self.mistakes = mistakes;
        self.from_ply = from_ply;
        self.review = self.reviews.get(&id).cloned();
        self.stats_recorded |= counted;
        self.reopened = self.game.result.is_some();
    }

    /// Put the game on the board into the history, once you have made a move in it.
    fn save_history(&mut self) {
        let you_moved = self.game.positions[..self.game.moves.len()]
            .iter()
            .any(|p| p.turn() == self.human);
        if self.unsaved || !you_moved {
            return;
        }
        self.update_opening();
        self.history.save(self.started, self.saved_text());
    }

    /// Open a game from the history: replay it if it's over, carry on if it isn't.
    pub fn open_saved(&mut self, id: u64) {
        self.save_history();
        let Some(text) = self.history.get(id).map(|e| e.text.clone()) else {
            return;
        };
        match pgn::parse(&text) {
            Ok(p) => self.load_saved(p, id),
            Err(e) => {
                self.toast(format!("Couldn't read that game: {e}"));
                return;
            }
        }
        self.editor = None;
        self.tab = Tab::Game;
        if self.game.result.is_some() {
            self.banner_dismissed = true;
            self.go_to(0);
            self.toast("Use ◀ ▶ or the arrow keys to step through the game.");
        } else {
            self.toast("Carry on where you left off.");
        }
    }

    pub fn delete_saved(&mut self, id: u64) {
        match self.history.delete(id) {
            Ok(()) if id == self.started => {
                self.unsaved = true;
                self.autosave_key = NOT_SAVED;
            }
            Ok(()) => {}
            Err(e) => self.toast(format!("Couldn't delete that game: {e}")),
        }
    }

    fn memory(&self, full: bool) -> String {
        if self.settings.remember_games {
            self.history.memory(self.started, full)
        } else {
            String::new()
        }
    }

    /// What Claude had last said at the position on the board.
    pub fn shown_comment(&self) -> &str {
        if self.is_live() {
            return &self.claude_comment;
        }
        let seen = &self.game.moves[..self.view_index()];
        seen.iter().rev().find_map(|m| m.comment.as_deref()).unwrap_or("")
    }

    /// Claude's last evaluation at the position on the board, and the move it came after.
    pub fn shown_eval(&self) -> Option<(Eval, usize)> {
        if self.is_live() {
            return self.eval;
        }
        let seen = &self.game.moves[..self.view_index()];
        seen.iter()
            .enumerate()
            .rev()
            .find_map(|(i, m)| m.eval.map(|e| (e, i + 1)))
    }

    fn load_pgn_text(&mut self, text: &str) -> Result<(), String> {
        let p = pgn::parse(text)?;
        if p.game.moves.is_empty() && p.headers.is_empty() {
            return Err("No game found in that text.".into());
        }
        self.load_parsed(p, true);
        Ok(())
    }

    fn save_pgn(&mut self) {
        let text = self.pgn_text();
        let (y, mo, d, h, mi) = date_parts(level::time_seed() / 1_000_000_000);
        let name = format!("chess-vs-claude-{y:04}{mo:02}{d:02}-{h:02}{mi:02}.pgn");
        match pick_save_path(&name) {
            Some(path) => {
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                match std::fs::write(&path, text) {
                    Ok(()) => self.toast(format!("Saved to {}", path.display())),
                    Err(e) => self.toast(format!("Couldn't save: {e}")),
                }
            }
            None => {}
        }
    }

    fn open_pgn(&mut self) {
        match pick_open_path() {
            OpenChoice::File(path) => match std::fs::read_to_string(&path) {
                Ok(t) => {
                    if let Err(e) = self.load_pgn_text(&t) {
                        self.toast(format!("Couldn't read that game: {e}"));
                    }
                }
                Err(e) => self.toast(format!("Couldn't open the file: {e}")),
            },
            OpenChoice::Paste => self.paste = Some((String::new(), None)),
            OpenChoice::Cancelled => {}
        }
    }

    fn autosave(&mut self) {
        if !self.persist {
            return;
        }
        let key = (
            self.game_id,
            self.game.moves.len(),
            self.game.result.is_some(),
            self.unsaved,
        );
        if key == self.autosave_key {
            return;
        }
        self.autosave_key = key;
        self.save_history();
        if let Some(d) = settings::dir() {
            let _ = std::fs::create_dir_all(&d);
            let _ = std::fs::write(d.join("last-game.pgn"), self.saved_text());
        }
    }

    fn save_settings_if_changed(&mut self) {
        let t = self.settings.to_text();
        if t != self.saved_settings {
            self.saved_settings = t;
            if self.persist {
                let _ = self.settings.save();
            }
        }
    }

    fn update_opening(&mut self) {
        let key = (self.game_id, self.game.positions.len());
        if key != self.opening_key {
            self.opening_key = key;
            self.opening = if self.game.starts_from_standard() {
                openings::lookup(&self.game.positions)
            } else {
                None
            };
        }
    }
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

fn now_ms() -> u64 {
    level::time_seed() / 1_000_000
}

/// UTC date and time from Unix seconds: (year, month, day, hour, minute).
pub fn date_parts(secs: u64) -> (i64, u32, u32, u32, u32) {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Howard Hinnant's civil-from-days algorithm.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d, (rem / 3600) as u32, ((rem / 60) % 60) as u32)
}

#[allow(dead_code)]
enum OpenChoice {
    File(PathBuf),
    Paste,
    Cancelled,
}

#[cfg(windows)]
fn pick_open_path() -> OpenChoice {
    let mut dlg = rfd::FileDialog::new()
        .set_title("Open a PGN game")
        .add_filter("PGN game", &["pgn"])
        .add_filter("All files", &["*"]);
    if let Some(d) = settings::games_dir().filter(|d| d.is_dir()) {
        dlg = dlg.set_directory(d);
    }
    match dlg.pick_file() {
        Some(p) => OpenChoice::File(p),
        None => OpenChoice::Cancelled,
    }
}

#[cfg(not(windows))]
fn pick_open_path() -> OpenChoice {
    OpenChoice::Paste
}

#[cfg(windows)]
fn pick_save_path(name: &str) -> Option<PathBuf> {
    let mut dlg = rfd::FileDialog::new()
        .set_title("Save game as PGN")
        .add_filter("PGN game", &["pgn"])
        .set_file_name(name);
    if let Some(d) = settings::games_dir() {
        let _ = std::fs::create_dir_all(&d);
        dlg = dlg.set_directory(d);
    }
    dlg.save_file()
}

#[cfg(not(windows))]
fn pick_save_path(name: &str) -> Option<PathBuf> {
    settings::games_dir().map(|d| d.join(name))
}

fn glyph(role: Role, solid: bool) -> &'static str {
    match (role, solid) {
        (Role::King, true) => "♚",
        (Role::Queen, true) => "♛",
        (Role::Rook, true) => "♜",
        (Role::Bishop, true) => "♝",
        (Role::Knight, true) => "♞",
        (Role::Pawn, true) => "♟",
        (Role::King, false) => "♔",
        (Role::Queen, false) => "♕",
        (Role::Rook, false) => "♖",
        (Role::Bishop, false) => "♗",
        (Role::Knight, false) => "♘",
        (Role::Pawn, false) => "♙",
    }
}

fn paint_piece(painter: &egui::Painter, center: Pos2, size: f32, role: Role, color: Color) {
    let font = FontId::new(size, FontFamily::Name("pieces".into()));
    // Glyphs sit a little high; nudge them down.
    let c = center + Vec2::new(0.0, size * 0.04);
    match color {
        Color::White => {
            painter.text(
                c,
                Align2::CENTER_CENTER,
                glyph(role, true),
                font.clone(),
                Color32::WHITE,
            );
            painter.text(c, Align2::CENTER_CENTER, glyph(role, false), font, Color32::BLACK);
        }
        Color::Black => {
            // A faint light outline keeps black pieces readable on dark squares.
            for d in [
                Vec2::new(0.8, 0.0),
                Vec2::new(-0.8, 0.0),
                Vec2::new(0.0, 0.8),
                Vec2::new(0.0, -0.8),
            ] {
                painter.text(
                    c + d,
                    Align2::CENTER_CENTER,
                    glyph(role, true),
                    font.clone(),
                    Color32::from_white_alpha(70),
                );
            }
            painter.text(
                c,
                Align2::CENTER_CENTER,
                glyph(role, true),
                font,
                Color32::from_rgb(20, 20, 20),
            );
        }
    }
}

fn paint_arrow(painter: &egui::Painter, from: Pos2, to: Pos2, width: f32, color: Color32) {
    let dir = (to - from).normalized();
    let head = width * 2.6;
    let tip = to - dir * (width * 0.6);
    let base = tip - dir * head;
    let normal = Vec2::new(-dir.y, dir.x);
    painter.line_segment([from + dir * (width * 0.8), base], Stroke::new(width, color));
    painter.add(egui::Shape::convex_polygon(
        vec![tip, base + normal * head * 0.55, base - normal * head * 0.55],
        color,
        Stroke::NONE,
    ));
}

fn reach_color(c: Color) -> Color32 {
    if c == Color::White {
        Color32::from_rgb(255, 171, 0)
    } else {
        Color32::from_rgb(47, 123, 255)
    }
}

/// A move drawn as an arc from the piece to where it can go. `on`: picked out (`Some(true)`),
/// faded because another piece is picked out (`Some(false)`), or neither.
fn paint_reach(painter: &egui::Painter, from: Pos2, to: Pos2, s: f32, m: &Reach, on: Option<bool>) {
    let alpha = match on {
        Some(true) => 1.0,
        Some(false) => 0.1,
        None if m.opening.is_some() => 0.85,
        None => 0.55,
    };
    let width = s * match on {
        Some(true) => 0.08,
        _ if m.opening.is_some() => 0.06,
        _ => 0.045,
    };
    let color = reach_color(m.color).gamma_multiply(alpha);
    let d = to - from;
    let len = d.length().max(1.0);
    // Bow upwards; straight up-and-down moves bow to the right.
    let mut n = Vec2::new(d.y, -d.x) / len;
    if n.y > 0.01 || (n.y.abs() <= 0.01 && n.x < 0.0) {
        n = -n;
    }
    let ctrl = from + d * 0.5 + n * (0.14 * s + len * 0.13);
    let arc = |stroke: Stroke| {
        painter.add(egui::epaint::QuadraticBezierShape::from_points_stroke(
            [from, ctrl, to],
            false,
            Color32::TRANSPARENT,
            stroke,
        ));
    };
    if on == Some(true) {
        arc(Stroke::new(s * 0.13, Color32::from_black_alpha(115)));
    }
    arc(Stroke::new(width, color));
    if m.capture {
        let red = Color32::from_rgb(229, 40, 30).gamma_multiply(alpha);
        painter.circle_stroke(to, s * 0.42, Stroke::new(s * 0.07, red));
    } else {
        let edge = Color32::from_black_alpha((128.0 * alpha) as u8);
        let r = if on == Some(true) { 0.13 } else { 0.09 };
        painter.circle(to, s * r, color, Stroke::new(s * 0.025, edge));
    }
}

/// An opening name standing just above the square its move goes to.
fn paint_opening_label(painter: &egui::Painter, board: Rect, at: Pos2, m: &Reach) {
    let Some(name) = &m.opening else { return };
    let text = format!("{}  {}", m.san, name);
    let wrap = board.width() * 0.42;
    let g = painter.layout(text, FontId::proportional(13.0), Color32::from_rgb(43, 25, 13), wrap);
    let size = g.size() + Vec2::new(12.0, 5.0);
    let mut r = Rect::from_center_size(at - Vec2::new(0.0, board.width() * 0.025 + size.y / 2.0), size);
    let dx = (board.left() + 4.0 - r.left()).max(0.0) + (board.right() - 4.0 - r.right()).min(0.0);
    let dy = (board.top() + 4.0 - r.top()).max(0.0);
    r = r.translate(Vec2::new(dx, dy));
    painter.rect_filled(r, 5.0, Color32::from_rgb(255, 248, 238));
    painter.galley(r.min + Vec2::new(6.0, 2.5), g, Color32::BLACK);
}

// ---------------------------------------------------------------------------
// Drawing the board
// ---------------------------------------------------------------------------

impl ChessApp {
    fn bottom_color(&self) -> Color {
        if self.flipped { !self.human } else { self.human }
    }

    fn square_at(&self, board: Rect, p: Pos2, bottom: Color) -> Option<Square> {
        if !board.contains(p) {
            return None;
        }
        let s = board.width() / 8.0;
        let col = (((p.x - board.left()) / s) as u32).min(7);
        let row = (((p.y - board.top()) / s) as u32).min(7);
        let (f, r) = if bottom == Color::White {
            (col, 7 - row)
        } else {
            (7 - col, row)
        };
        Some(Square::from_coords(File::new(f), Rank::new(r)))
    }

    fn square_rect(board: Rect, sq: Square, bottom: Color) -> Rect {
        let s = board.width() / 8.0;
        let (f, r) = (u32::from(sq.file()), u32::from(sq.rank()));
        let (col, row) = if bottom == Color::White { (f, 7 - r) } else { (7 - f, r) };
        Rect::from_min_size(board.min + Vec2::new(col as f32 * s, row as f32 * s), Vec2::splat(s))
    }

    fn theme(&self) -> &'static BoardTheme {
        &BOARD_THEMES[self.settings.board_theme.min(BOARD_THEMES.len() - 1)]
    }

    fn paint_squares(&self, painter: &egui::Painter, board: Rect, bottom: Color) {
        let theme = self.theme();
        for i in 0..64u32 {
            let sq = Square::new(i);
            let light = (u32::from(sq.file()) + u32::from(sq.rank())) % 2 == 1;
            painter.rect_filled(
                Self::square_rect(board, sq, bottom),
                0.0,
                if light { theme.light } else { theme.dark },
            );
        }
        if self.settings.show_coords {
            let s = board.width() / 8.0;
            let font = FontId::proportional((s * 0.17).clamp(9.0, 15.0));
            for i in 0..8u32 {
                let (file_ch, rank_ch) = if bottom == Color::White {
                    ((b'a' + i as u8) as char, (b'8' - i as u8) as char)
                } else {
                    ((b'h' - i as u8) as char, (b'1' + i as u8) as char)
                };
                // Text colour: the opposite shade of the square it sits on.
                let bottom_light = i % 2 == 1;
                let left_light = i % 2 == 0;
                let file_pos = Pos2::new(board.left() + (i as f32 + 1.0) * s - 3.0, board.bottom() - 2.0);
                painter.text(
                    file_pos,
                    Align2::RIGHT_BOTTOM,
                    file_ch,
                    font.clone(),
                    if bottom_light { theme.dark } else { theme.light },
                );
                let rank_pos = Pos2::new(board.left() + 3.0, board.top() + i as f32 * s + 2.0);
                painter.text(
                    rank_pos,
                    Align2::LEFT_TOP,
                    rank_ch,
                    font.clone(),
                    if left_light { theme.dark } else { theme.light },
                );
            }
        }
    }

    /// Work out the arcs again if the position on the board or the switches changed.
    fn update_reach(&mut self) {
        let (w, b) = (self.settings.all_white, self.settings.all_black);
        if !w && !b {
            self.reach.clear();
            self.reach_key = Default::default();
            return;
        }
        let key = (fen(self.shown_position()), w, b);
        if key == self.reach_key {
            return;
        }
        let pos = self.shown_position();
        let mut all = Vec::new();
        for (on, c) in [(w, Color::White), (b, Color::Black)] {
            if on {
                all.extend(reach::moves(pos, c));
            }
        }
        self.reach = all;
        self.reach_key = key;
    }

    /// Whether some moves are picked out, and the piece they belong to.
    fn reach_focus(&self, hover: Option<Square>) -> (bool, Option<Square>) {
        let starts = |sq: Option<Square>| sq.filter(|sq| self.reach.iter().any(|m| m.from == *sq));
        let piece = starts(self.selected.filter(|_| self.is_live())).or(starts(hover));
        (self.list_peek.is_some() || piece.is_some(), piece)
    }

    fn reach_hot(&self, m: &Reach, piece: Option<Square>) -> bool {
        match self.list_peek {
            Some((from, to)) => m.from == from && m.to == to,
            None => Some(m.from) == piece,
        }
    }

    fn paint_all_moves(&self, painter: &egui::Painter, board: Rect, bottom: Color, hover: Option<Square>) {
        let s = board.width() / 8.0;
        let (focus, piece) = self.reach_focus(hover);
        let hot = |m: &Reach| self.reach_hot(m, piece);
        let center = |sq| Self::square_rect(board, sq, bottom).center();
        for lit in [false, true] {
            for m in self.reach.iter().filter(|m| (focus && hot(m)) == lit) {
                paint_reach(painter, center(m.from), center(m.to), s, m, focus.then_some(lit));
            }
        }
        if !focus {
            return;
        }
        for m in self.reach.iter().filter(|m| hot(m)).take(8) {
            paint_opening_label(painter, board, center(m.to), m);
        }
    }

    /// The White and Black switches under the board.
    fn all_moves_row(&mut self, ui: &mut egui::Ui, rect: Rect) {
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.label("Show all moves:");
                self.all_moves_switches(ui);
                ui.add_space(10.0);
                ui.checkbox(&mut self.settings.three_d, "3D board")
                    .on_hover_text("Drag the board to turn it and scroll to zoom. The compass brings it back.");
            },
        );
    }

    fn all_moves_switches(&mut self, ui: &mut egui::Ui) {
        for (on, c) in [
            (&mut self.settings.all_white, Color::White),
            (&mut self.settings.all_black, Color::Black),
        ] {
            ui.checkbox(on, color_name(c))
                .on_hover_text(format!("Draw every move {} could make on the board", color_name(c)));
            let (r, _) = ui.allocate_exact_size(Vec2::new(12.0, 12.0), Sense::hover());
            ui.painter().circle_filled(r.center(), 5.0, reach_color(c));
            ui.add_space(8.0);
        }
    }

    /// The same moves as text in the Game tab. Pointing at one lights up its arc.
    fn all_moves_list(&mut self, ui: &mut egui::Ui) {
        self.update_reach();
        if !self.settings.all_white && !self.settings.all_black {
            return;
        }
        let pos = self.shown_position();
        let (turn, check) = (pos.turn(), pos.is_check());
        let mut peek = None;
        ui.add_space(6.0);
        ui.separator();
        egui::CollapsingHeader::new(RichText::new("All possible moves").strong())
            .default_open(true)
            .show(ui, |ui| {
                egui::ScrollArea::vertical().id_salt("reach").max_height(150.0).show(ui, |ui| {
                    for (on, c) in [
                        (self.settings.all_white, Color::White),
                        (self.settings.all_black, Color::Black),
                    ] {
                        if !on {
                            continue;
                        }
                        let n = self.reach.iter().filter(|m| m.color == c).count();
                        let note = if c == turn {
                            format!("{}: {n}", color_name(c))
                        } else if check {
                            format!("{}: not shown while {} is in check", color_name(c), color_name(turn))
                        } else {
                            format!("{}: {n} if it were {}'s turn", color_name(c), color_name(c))
                        };
                        ui.colored_label(reach_color(c), note);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(4.0, 2.0);
                            for m in self.reach.iter().filter(|m| m.color == c) {
                                let mut text = RichText::new(&m.san).monospace();
                                if m.opening.is_some() {
                                    text = text.strong();
                                }
                                let mut r = ui.selectable_label(false, text);
                                if let Some(o) = &m.opening {
                                    r = r.on_hover_text(o);
                                }
                                if r.hovered() {
                                    peek = Some((m.from, m.to));
                                }
                            }
                        });
                    }
                });
            });
        self.list_peek = peek;
    }

    fn board_ui(&mut self, ui: &mut egui::Ui, board: Rect) {
        if self.settings.three_d {
            self.solid_board_ui(ui, board);
        } else {
            self.flat_board_ui(ui, board);
        }
        self.board_banners(ui, board);
    }

    /// How far the last move's glide has got; `None` when nothing is moving.
    fn anim_progress(&mut self, ctx: &egui::Context) -> Option<f32> {
        let t = self.anim.as_ref()?.start.elapsed().as_secs_f32() / ANIM_SECS;
        if !self.is_live() || t >= 1.0 {
            self.anim = None;
            return None;
        }
        ctx.request_repaint();
        Some(t)
    }

    /// The square meant by a pointer position on the 3D board: a piece standing there, or the
    /// square itself.
    fn pick(&self, cam: &board3d::Camera, p: Pos2) -> Option<Square> {
        let pos = self.shown_position();
        let pieces: Vec<(Square, Role)> = pos.board().iter().map(|(sq, p)| (sq, p.role)).collect();
        let square = cam.square(p);
        let hits = cam.pieces_at(p, &pieces);
        if !self.is_live() {
            return hits.first().copied().or(square);
        }
        let legal = pos.legal_moves();
        let mine = |sq: &Square| pos.turn() == self.human && legal.iter().any(|m| m.from() == Some(*sq));
        let all = || hits.iter().copied().chain(square);
        if let Some(sel) = self.selected {
            // A tall piece can stand in front of the square you want to move to.
            let goes = |sq: &Square| legal.iter().any(|m| m.from() == Some(sel) && uci_squares(m).1 == *sq);
            if let Some(sq) = all().find(goes) {
                return Some(sq);
            }
        }
        all().find(mine).or(hits.first().copied()).or(square)
    }

    fn solid_board_ui(&mut self, ui: &mut egui::Ui, board: Rect) {
        let id = ui.scope_id().with("board3d");
        let response = ui.interact(board, id, Sense::click_and_drag());
        let painter = ui.painter_at(board);
        let live = self.is_live();
        let bottom = self.bottom_color();

        // Turning: drag anything that isn't a piece you can move
        if self.view_side != Some(bottom) {
            if self.view_side.is_some() {
                self.view_goal = Some((View::home(bottom), self.view3d.tilt, self.view3d.zoom));
            } else {
                self.view3d.az = View::home(bottom);
            }
            self.view_side = Some(bottom);
        }
        let compass = Rect::from_min_size(
            Pos2::new(board.right() - 80.0, board.top() + if live { 10.0 } else { 44.0 }),
            Vec2::splat(70.0),
        );
        let dial = ui
            .interact(compass, id.with("compass"), Sense::click_and_drag())
            .on_hover_text("Drag to turn the board. Click to face your side again.");
        if dial.clicked() {
            self.view_goal = Some((View::home(bottom), board3d::TILT, 1.0));
        }
        if let (true, Some(p)) = (dial.dragged(), dial.interact_pointer_pos()) {
            let angle = |p: Pos2| (p.x - compass.center().x).atan2(compass.center().y - p.y);
            let d = angle(p) - angle(p - dial.drag_delta());
            self.view3d.turn(d.sin().atan2(d.cos()), 0.0);
            self.view_goal = None;
        }
        if response.dragged() && self.drag_from.is_none() && !response.drag_started() {
            let d = response.drag_delta() * (3.4 / board.width());
            self.view3d.turn(-d.x, -d.y);
            self.view_goal = None;
        }
        if response.hovered() {
            let (scroll, pinch) = ui.input(|i| (i.smooth_scroll_delta().y, i.zoom_delta()));
            self.view3d.zoom = (self.view3d.zoom * (scroll * 0.002).exp() * pinch).clamp(0.7, 2.6);
        }
        if let Some((az, tilt, zoom)) = self.view_goal {
            let k = 1.0 - (-9.0 * ui.input(|i| i.stable_dt).min(0.05)).exp();
            let d = (az - self.view3d.az).sin().atan2((az - self.view3d.az).cos());
            self.view3d.turn(d * k, (tilt - self.view3d.tilt) * k);
            self.view3d.zoom += (zoom - self.view3d.zoom) * k;
            if d.abs() < 0.002 && (tilt - self.view3d.tilt).abs() < 0.002 && (zoom - self.view3d.zoom).abs() < 0.002 {
                self.view3d = View { az, tilt, zoom };
                self.view_goal = None;
            }
            ui.ctx().request_repaint();
        }

        let cam = self.view3d.camera(board);
        let pos = self.shown_position().clone();
        let pointer = ui.ctx().pointer_latest_pos();
        let anim_t = self.anim_progress(ui.ctx());

        // Table, board and squares
        let mut back = egui::Mesh::default();
        for (p, c) in [
            (board.left_top(), Color32::from_rgb(44, 27, 17)),
            (board.right_top(), Color32::from_rgb(44, 27, 17)),
            (board.right_bottom(), Color32::from_rgb(18, 10, 6)),
            (board.left_bottom(), Color32::from_rgb(18, 10, 6)),
        ] {
            back.colored_vertex(p, c);
        }
        back.add_triangle(0, 1, 2);
        back.add_triangle(0, 2, 3);
        painter.add(egui::Shape::mesh(back));
        board3d::paint_body(&painter, &cam);
        let theme = self.theme();
        let mut top = egui::Mesh::default();
        for sq in Square::ALL {
            cam.square_quad(&mut top, sq, if sq.is_light() { theme.light } else { theme.dark });
        }
        let idx = self.view_index();
        if idx > 0 {
            let last = &self.game.moves[idx - 1];
            for sq in last.from.into_iter().chain([last.to]) {
                cam.square_quad(&mut top, sq, LAST_MOVE);
            }
        }
        if let (Some(sel), true) = (self.selected, live) {
            cam.square_quad(&mut top, sel, SELECTED);
        }
        painter.add(egui::Shape::mesh(top));
        let disc = |c: V3, r: f32, color: Color32| {
            painter.add(egui::Shape::convex_polygon(cam.disc(c, r), color, Stroke::NONE));
        };
        let ring = |c: V3, r: f32, stroke: Stroke| {
            painter.add(egui::Shape::closed_line(cam.disc(c, r), stroke));
        };
        if pos.is_check() {
            if let Some(k) = pos.board().king_of(pos.turn()) {
                disc(board3d::square_pos(k, 0.0), 0.47, CHECK);
            }
        }
        if let (Some(sel), true, true) = (self.selected, live, self.settings.show_legal) {
            for m in pos.legal_moves().iter().filter(|m| m.from() == Some(sel)) {
                let c = board3d::square_pos(uci_squares(m).1, 0.0);
                if m.is_capture() {
                    ring(c, 0.44, Stroke::new(cam.unit(c) * 0.07, TARGET));
                } else {
                    disc(c, 0.15, TARGET);
                }
            }
        }
        if self.settings.show_coords {
            for i in 0..8u32 {
                let p = i as f32 - 3.5;
                let file = ((b'a' + i as u8) as char, [V3(p, 0.0, 4.3), V3(p, 0.0, -4.3)]);
                let rank = ((b'8' - i as u8) as char, [V3(-4.3, 0.0, p), V3(4.3, 0.0, p)]);
                for (ch, places) in [file, rank] {
                    for c in places {
                        painter.text(
                            cam.at(c),
                            Align2::CENTER_CENTER,
                            ch,
                            FontId::proportional(cam.unit(c) * 0.3),
                            Color32::from_rgb(240, 214, 171),
                        );
                    }
                }
            }
        }

        // Pieces
        let mut pieces: Vec<(V3, Role, Color)> = Vec::with_capacity(32);
        for (sq, p) in pos.board().iter() {
            let mut at = board3d::square_pos(sq, 0.0);
            let mut role = p.role;
            if Some(sq) == self.drag_from {
                if let Some(g) = pointer.and_then(|p| cam.ground(p)) {
                    at = V3(g.0.clamp(-5.0, 5.0), 0.35, g.2.clamp(-5.0, 5.0));
                }
            } else if let (Some(a), Some(t)) = (self.anim.as_ref().filter(|a| a.to == sq), anim_t) {
                let e = 1.0 - (1.0 - t).powi(3);
                at = board3d::square_pos(a.from, 0.0).lerp(at, e);
                at.1 = (t * std::f32::consts::PI).sin() * if a.piece.role == Role::Knight { 1.2 } else { 0.3 };
                // Promotions glide as the pawn, then show the new piece.
                role = a.piece.role;
            }
            pieces.push((at, role, p.color));
        }
        for &(at, role, _) in &pieces {
            board3d::paint_shadow(&painter, &cam, at, role);
        }
        board3d::paint_pieces(&painter, &cam, &pieces);

        // Every possible move, as arcs standing over the board
        self.update_reach();
        let over = response.hover_pos().filter(|_| !dial.hovered());
        let hover = over.and_then(|p| self.pick(&cam, p));
        if !self.reach.is_empty() && anim_t.is_none() {
            let (focus, piece) = self.reach_focus(hover);
            for lit in [false, true] {
                for m in self.reach.iter().filter(|m| (focus && self.reach_hot(m, piece)) == lit) {
                    let alpha = match (focus, lit) {
                        (true, true) => 1.0,
                        (true, false) => 0.08,
                        _ if m.opening.is_some() => 0.9,
                        _ => 0.5,
                    };
                    let color = reach_color(m.color).gamma_multiply(alpha);
                    let c = board3d::square_pos(m.to, 0.03);
                    let u = cam.unit(c);
                    let line = board3d::arc(&cam, m.from, m.to);
                    if lit {
                        let edge = Stroke::new(u * 0.13, Color32::from_black_alpha(115));
                        painter.add(egui::Shape::line(line.clone(), edge));
                    }
                    let width = if lit { 0.09 } else { 0.05 };
                    painter.add(egui::Shape::line(line, Stroke::new(u * width, color)));
                    if m.capture {
                        let red = Color32::from_rgb(229, 40, 30).gamma_multiply(alpha);
                        ring(c, 0.41, Stroke::new(u * 0.07, red));
                    } else {
                        disc(c, if lit { 0.13 } else { 0.09 }, color);
                    }
                }
            }
            if focus {
                for m in self.reach.iter().filter(|m| self.reach_hot(m, piece)).take(8) {
                    paint_opening_label(&painter, board, cam.at(board3d::square_pos(m.to, 0.1)), m);
                }
            }
        }
        self.list_peek = None;

        // Hint arrow
        if let (Some(h), true) = (&self.hint, live) {
            if let (Some(m), true) = (h.mv, h.at_ply == self.game.moves.len()) {
                if let (Some(from), to) = uci_squares(&m) {
                    let line = board3d::arc(&cam, from, to);
                    let w = cam.unit(board3d::square_pos(to, 0.0)) * 0.15;
                    painter.add(egui::Shape::line(line[..=19].to_vec(), Stroke::new(w, HINT)));
                    paint_arrow(&painter, line[18], line[24], w, HINT);
                }
            }
        }

        self.paint_compass(ui.painter(), compass);

        // Input
        if response.drag_started() && self.can_move_now() {
            let origin = ui.input(|i| i.pointer.press_origin());
            if let Some(sq) = origin.and_then(|p| self.pick(&cam, p)) {
                let own = pos.board().piece_at(sq).is_some_and(|p| p.color == self.human);
                if own && pos.legal_moves().iter().any(|m| m.from() == Some(sq)) {
                    self.drag_from = Some(sq);
                    self.selected = Some(sq);
                }
            }
        }
        if response.drag_stopped() {
            if let Some(from) = self.drag_from.take() {
                if let Some(to) = pointer.and_then(|p| cam.square(p)) {
                    self.human_drag(from, to);
                }
            }
        }
        if response.clicked() && live {
            match response.interact_pointer_pos().and_then(|p| self.pick(&cam, p)) {
                Some(sq) => self.human_click(sq),
                None => self.selected = None,
            }
        }
        if response.secondary_clicked() {
            self.selected = None;
        }
        if self.drag_from.is_some() || response.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        } else if over.is_some() {
            let own = hover.and_then(|sq| pos.board().piece_at(sq)).is_some_and(|p| p.color == self.human);
            let icon = if live && own { egui::CursorIcon::PointingHand } else { egui::CursorIcon::Grab };
            ui.ctx().set_cursor_icon(icon);
        }
    }

    /// The dial in the corner: B points at Black's side of the board, W at White's.
    fn paint_compass(&self, painter: &egui::Painter, r: Rect) {
        let brass = Color32::from_rgb(202, 161, 94);
        let c = r.center();
        let radius = r.width() / 2.0;
        let dir = |a: f32| Vec2::new(a.sin(), -a.cos());
        painter.circle_filled(c + Vec2::new(0.0, 3.0), radius + 1.0, Color32::from_black_alpha(90));
        painter.circle_filled(c, radius, brass);
        painter.circle_filled(c, radius * 0.9, Color32::from_rgb(35, 21, 12));
        let az = self.view3d.az;
        for i in 0..24 {
            let d = dir(az + i as f32 / 24.0 * std::f32::consts::TAU);
            let (inner, w) = if i % 6 == 0 { (0.68, 2.0) } else { (0.76, 1.0) };
            painter.line_segment([c + d * radius * inner, c + d * radius * 0.85], Stroke::new(w, brass));
        }
        let side = dir(az + std::f32::consts::FRAC_PI_2) * radius * 0.13;
        for (a, needle, bg, ink, text) in [
            (az, Color32::from_rgb(255, 106, 61), Color32::from_rgb(13, 7, 5), Color32::WHITE, "B"),
            (
                az + std::f32::consts::PI,
                Color32::from_rgb(243, 228, 200),
                Color32::from_rgb(255, 246, 228),
                Color32::from_rgb(43, 25, 13),
                "W",
            ),
        ] {
            let d = dir(a);
            painter.add(egui::Shape::convex_polygon(
                vec![c + d * radius * 0.44, c + side, c - side],
                needle,
                Stroke::NONE,
            ));
            let p = c + d * radius * 0.61;
            painter.circle(p, radius * 0.23, bg, Stroke::new(1.5, brass));
            painter.text(p, Align2::CENTER_CENTER, text, FontId::proportional(radius * 0.32), ink);
        }
        painter.circle_filled(c, radius * 0.09, brass);
    }

    fn flat_board_ui(&mut self, ui: &mut egui::Ui, board: Rect) {
        let id = ui.scope_id().with("board");
        let response = ui.interact(board, id, Sense::click_and_drag());
        let painter = ui.painter_at(board.expand(2.0));
        let bottom = self.bottom_color();
        let s = board.width() / 8.0;
        let idx = self.view_index();
        let live = self.is_live();
        let pos = self.shown_position().clone();

        self.paint_squares(&painter, board, bottom);

        // Last move (of the shown position)
        if idx > 0 {
            let last = &self.game.moves[idx - 1];
            if let Some(from) = last.from {
                painter.rect_filled(Self::square_rect(board, from, bottom), 0.0, LAST_MOVE);
            }
            painter.rect_filled(Self::square_rect(board, last.to, bottom), 0.0, LAST_MOVE);
        }
        // King in check
        if pos.is_check() {
            if let Some(k) = pos.board().king_of(pos.turn()) {
                let r = Self::square_rect(board, k, bottom);
                painter.circle_filled(r.center(), s * 0.46, CHECK);
            }
        }
        // Selection
        if let (Some(sel), true) = (self.selected, live) {
            painter.rect_filled(Self::square_rect(board, sel, bottom), 0.0, SELECTED);
        }
        // Hover outline while dragging
        let pointer = ui.ctx().pointer_latest_pos();
        if self.drag_from.is_some() {
            if let Some(sq) = pointer.and_then(|p| self.square_at(board, p, bottom)) {
                painter.rect_stroke(
                    Self::square_rect(board, sq, bottom).shrink(1.5),
                    0.0,
                    Stroke::new(3.0, Color32::from_white_alpha(170)),
                    egui::StrokeKind::Inside,
                );
            }
        }

        // Animation of the last move
        let anim_t = self.anim_progress(ui.ctx());

        // Pieces
        for i in 0..64u32 {
            let sq = Square::new(i);
            if Some(sq) == self.drag_from {
                continue;
            }
            if let (Some(a), Some(_)) = (&self.anim, anim_t) {
                if a.to == sq {
                    continue;
                }
            }
            if let Some(p) = pos.board().piece_at(sq) {
                paint_piece(
                    &painter,
                    Self::square_rect(board, sq, bottom).center(),
                    s * 0.82,
                    p.role,
                    p.color,
                );
            }
        }
        if let (Some(a), Some(t)) = (&self.anim, anim_t) {
            let e = 1.0 - (1.0 - t).powi(3);
            let from = Self::square_rect(board, a.from, bottom).center();
            let to = Self::square_rect(board, a.to, bottom).center();
            let p = from + (to - from) * e;
            // Promotions animate as the pawn, then show the new piece.
            let piece = pos.board().piece_at(a.to).filter(|_| t > 0.9).unwrap_or(a.piece);
            paint_piece(&painter, p, s * 0.82, piece.role, piece.color);
        }

        // Legal target markers
        if let (Some(sel), true, true) = (self.selected, live, self.settings.show_legal) {
            for m in pos.legal_moves().iter().filter(|m| m.from() == Some(sel)) {
                let (_, to) = uci_squares(m);
                let r = Self::square_rect(board, to, bottom);
                if m.is_capture() {
                    painter.circle_stroke(r.center(), s * 0.44, Stroke::new(s * 0.07, TARGET));
                } else {
                    painter.circle_filled(r.center(), s * 0.15, TARGET);
                }
            }
        }

        // Every possible move
        self.update_reach();
        if !self.reach.is_empty() && anim_t.is_none() {
            let hover = response.hover_pos().and_then(|p| self.square_at(board, p, bottom));
            self.paint_all_moves(&painter, board, bottom, hover);
        }
        self.list_peek = None;

        // Hint arrow
        if let (Some(h), true) = (&self.hint, live) {
            if let (Some(m), true) = (h.mv, h.at_ply == self.game.moves.len()) {
                let (from, to) = uci_squares(&m);
                if let Some(from) = from {
                    paint_arrow(
                        &painter,
                        Self::square_rect(board, from, bottom).center(),
                        Self::square_rect(board, to, bottom).center(),
                        s * 0.16,
                        HINT,
                    );
                }
            }
        }

        // Dragged piece follows the pointer
        if let (Some(from), Some(p)) = (self.drag_from, pointer) {
            if let Some(piece) = pos.board().piece_at(from) {
                paint_piece(&ui.painter().clone(), p, s * 0.9, piece.role, piece.color);
            }
        }

        painter.rect_stroke(
            board,
            0.0,
            Stroke::new(1.0, Color32::from_gray(60)),
            egui::StrokeKind::Outside,
        );

        // Input
        if response.drag_started() {
            if let Some(sq) = response
                .interact_pointer_pos()
                .and_then(|p| self.square_at(board, p, bottom))
            {
                let own = pos.board().piece_at(sq).is_some_and(|p| p.color == self.human);
                if own && self.can_move_now() {
                    self.drag_from = Some(sq);
                    self.selected = Some(sq);
                }
            }
        }
        if response.drag_stopped() {
            if let Some(from) = self.drag_from.take() {
                if let Some(to) = pointer.and_then(|p| self.square_at(board, p, bottom)) {
                    self.human_drag(from, to);
                }
            }
        }
        if response.clicked() {
            if let Some(sq) = response
                .interact_pointer_pos()
                .and_then(|p| self.square_at(board, p, bottom))
            {
                if live {
                    self.human_click(sq);
                }
            }
        }
        if response.secondary_clicked() {
            self.selected = None;
        }

    }

    fn board_banners(&mut self, ui: &mut egui::Ui, board: Rect) {
        let painter = ui.painter_at(board.expand(2.0));
        let idx = self.view_index();
        let live = self.is_live();
        // Banner while looking at an earlier position
        if !live {
            let r = Rect::from_min_size(
                board.left_top() + Vec2::new(8.0, 8.0),
                Vec2::new(board.width() - 16.0, 28.0),
            );
            painter.rect_filled(r, 6.0, Color32::from_black_alpha(170));
            painter.text(
                r.center(),
                Align2::CENTER_CENTER,
                format!(
                    "Viewing move {} of {} — press End or ⏭ to go back to the game",
                    idx,
                    self.game.moves.len()
                ),
                FontId::proportional(13.0),
                Color32::WHITE,
            );
        }

        // Game over banner
        if let (Some(end), true, false) = (self.game.result.clone(), live, self.banner_dismissed) {
            let w = (board.width() * 0.78).min(420.0);
            let r = Rect::from_center_size(board.center(), Vec2::new(w, 132.0));
            painter.rect_filled(r, 12.0, Color32::from_black_alpha(215));
            let you = match end.winner {
                Some(c) if c == self.human => "You win!",
                Some(_) => "Claude wins",
                None => "Draw",
            };
            painter.text(
                r.center_top() + Vec2::new(0.0, 26.0),
                Align2::CENTER_CENTER,
                you,
                FontId::proportional(24.0),
                Color32::WHITE,
            );
            painter.text(
                r.center_top() + Vec2::new(0.0, 54.0),
                Align2::CENTER_CENTER,
                &end.text,
                FontId::proportional(14.0),
                Color32::from_gray(210),
            );
            let row = Rect::from_center_size(r.center_bottom() - Vec2::new(0.0, 28.0), Vec2::new(w - 24.0, 30.0));
            ui.scope_builder(
                UiBuilder::new()
                    .max_rect(row)
                    .layout(Layout::left_to_right(Align::Center)),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let bw = (row.width() - 16.0) / 3.0;
                    if ui.add_sized([bw, 28.0], egui::Button::new("New game…")).clicked() {
                        self.show_new_game = true;
                    }
                    if ui
                        .add_sized([bw, 28.0], egui::Button::new("Review with Claude"))
                        .clicked()
                    {
                        self.tab = Tab::Review;
                        self.banner_dismissed = true;
                        if self.review.is_none() && self.coach_job.is_none() {
                            self.ask_review(&ui.ctx().clone());
                        }
                    }
                    if ui.add_sized([bw, 28.0], egui::Button::new("Close")).clicked() {
                        self.banner_dismissed = true;
                    }
                },
            );
        }
    }

    fn eval_bar(&self, painter: &egui::Painter, rect: Rect) {
        let bottom = self.bottom_color();
        painter.rect_filled(rect, 3.0, Color32::from_gray(40));
        let share = self.shown_eval().map(|(e, _)| e.white_share()).unwrap_or(0.5);
        let white_h = rect.height() * share;
        let white_rect = if bottom == Color::White {
            Rect::from_min_max(Pos2::new(rect.left(), rect.bottom() - white_h), rect.max)
        } else {
            Rect::from_min_max(rect.min, Pos2::new(rect.right(), rect.top() + white_h))
        };
        painter.rect_filled(white_rect, 3.0, Color32::from_gray(235));
        painter.line_segment(
            [rect.left_center(), rect.right_center()],
            Stroke::new(1.0, Color32::from_rgb(200, 60, 60)),
        );
        if let Some((e, _)) = self.shown_eval() {
            let white_ahead = e.bar_value() >= 0.0;
            let at_bottom = white_ahead == (bottom == Color::White);
            let (p, align, col) = if at_bottom {
                (
                    rect.center_bottom() - Vec2::new(0.0, 3.0),
                    Align2::CENTER_BOTTOM,
                    if white_ahead { Color32::BLACK } else { Color32::WHITE },
                )
            } else {
                (
                    rect.center_top() + Vec2::new(0.0, 3.0),
                    Align2::CENTER_TOP,
                    if white_ahead { Color32::BLACK } else { Color32::WHITE },
                )
            };
            painter.text(
                p,
                align,
                e.label().trim_start_matches('+'),
                FontId::proportional(9.5),
                col,
            );
        }
        painter.rect_stroke(
            rect,
            3.0,
            Stroke::new(1.0, Color32::from_gray(70)),
            egui::StrokeKind::Outside,
        );
    }

    fn player_bar(&self, ui: &egui::Ui, rect: Rect, color: Color) {
        let painter = ui.painter_at(rect);
        let is_human = color == self.human;
        let text_col = ui.visuals().text_color();
        let weak = ui.visuals().weak_text_color();
        let to_move = self.game.result.is_none() && self.game.pos().turn() == color;

        // Side marker
        let dot = Pos2::new(rect.left() + 12.0, rect.center().y);
        painter.circle_filled(
            dot,
            8.0,
            if color == Color::White {
                Color32::from_gray(240)
            } else {
                Color32::from_gray(25)
            },
        );
        painter.circle_stroke(
            dot,
            8.0,
            Stroke::new(
                if to_move { 2.5 } else { 1.0 },
                if to_move { GREEN } else { Color32::from_gray(120) },
            ),
        );

        let name = if is_human {
            "You".to_string()
        } else {
            format!("Claude · Level {} · {}", self.level, self.personality.name())
        };
        let galley = painter.layout_no_wrap(name, FontId::proportional(15.0), text_col);
        let name_w = galley.size().x;
        painter.galley(
            Pos2::new(rect.left() + 28.0, rect.center().y - galley.size().y / 2.0),
            galley,
            text_col,
        );
        let mut x = rect.left() + 34.0 + name_w;

        if !is_human {
            if let Some(job) = &self.move_job {
                let secs = job.started.elapsed().as_secs();
                let dots = ".".repeat((job.started.elapsed().as_millis() / 400 % 4) as usize);
                let g = painter.layout_no_wrap(format!("thinking{dots} {secs}s"), FontId::proportional(13.0), AMBER);
                let w = g.size().x;
                painter.galley(Pos2::new(x, rect.center().y - g.size().y / 2.0), g, AMBER);
                x += w + 8.0;
            }
        }

        // Pieces this side has captured (the other side's losses) and the material lead.
        let cap = self.game.captured();
        let taken = if color == Color::White {
            &cap.black_lost
        } else {
            &cap.white_lost
        };
        let font = FontId::new(17.0, FontFamily::Name("pieces".into()));
        let mut prev: Option<Role> = None;
        for r in taken {
            if prev.is_some_and(|p| p != *r) {
                x += 4.0;
            }
            prev = Some(*r);
            painter.text(
                Pos2::new(x, rect.center().y),
                Align2::LEFT_CENTER,
                glyph(*r, true),
                font.clone(),
                weak,
            );
            x += 9.0;
        }
        let lead = if color == Color::White {
            cap.balance
        } else {
            -cap.balance
        };
        if lead > 0 {
            painter.text(
                Pos2::new(x + 10.0, rect.center().y),
                Align2::LEFT_CENTER,
                format!("+{lead}"),
                FontId::proportional(13.0),
                weak,
            );
        }

        // Clock
        if let Some(c) = &self.clock {
            let now = Instant::now();
            let running = c.running() == Some(color) && self.game.result.is_none();
            let text = if c.is_timed(color) {
                clock::format(c.left(color, now))
            } else {
                "—".to_string()
            };
            let low = c.is_timed(color) && c.left(color, now) < Duration::from_secs(20);
            let r = Rect::from_min_size(
                Pos2::new(rect.right() - 92.0, rect.top() + 3.0),
                Vec2::new(92.0, rect.height() - 6.0),
            );
            let bg = if running {
                if low {
                    Color32::from_rgb(170, 40, 40)
                } else {
                    Color32::from_gray(235)
                }
            } else {
                Color32::from_gray(70)
            };
            let fg = if running && !low {
                Color32::BLACK
            } else {
                Color32::from_gray(230)
            };
            painter.rect_filled(r, 5.0, bg);
            painter.text(r.center(), Align2::CENTER_CENTER, text, FontId::monospace(17.0), fg);
        }
    }

    fn nav_row(&mut self, ui: &mut egui::Ui, rect: Rect) {
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                let n = self.game.moves.len();
                let i = self.view_index();
                if ui
                    .add_enabled(i > 0, egui::Button::new("⏮"))
                    .on_hover_text("First position (Home)")
                    .clicked()
                {
                    self.go_to(0);
                }
                if ui
                    .add_enabled(i > 0, egui::Button::new("◀"))
                    .on_hover_text("Back one move (←)")
                    .clicked()
                {
                    self.step(-1);
                }
                if ui
                    .add_enabled(i < n, egui::Button::new("▶"))
                    .on_hover_text("Forward one move (→)")
                    .clicked()
                {
                    self.step(1);
                }
                if ui
                    .add_enabled(i < n, egui::Button::new("⏭"))
                    .on_hover_text("Back to the game (End)")
                    .clicked()
                {
                    self.go_to(n);
                }
                ui.add_space(6.0);
                let label = if self.is_live() {
                    format!("Move {} · live", n)
                } else {
                    format!("Move {i} of {n}")
                };
                ui.weak(label);
                if self.can_play_from_here()
                    && ui
                        .button(RichText::new("Play from here").strong())
                        .on_hover_text("Start a new game from the position on the board. This game stays in History.")
                        .clicked()
                {
                    self.play_from(i);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("⟲ Flip").on_hover_text("Turn the board around (F)").clicked() {
                        self.flipped = !self.flipped;
                    }
                    if let Some(o) = &self.opening {
                        ui.add(
                            egui::Label::new(RichText::new(format!("{} · {}", o.eco, o.name)).small().weak())
                                .truncate(),
                        );
                    }
                });
            },
        );
    }

    fn central_ui(&mut self, ui: &mut egui::Ui) {
        if self.editor.is_some() {
            self.editor_ui(ui);
            return;
        }
        let full = ui.available_rect_before_wrap();
        let bar_h = 34.0;
        let nav_h = 32.0;
        let all_h = 26.0;
        let eval_w = if self.settings.show_eval_bar { 22.0 } else { 0.0 };
        let side = (full.width() - eval_w - 16.0)
            .min(full.height() - 2.0 * bar_h - nav_h - all_h - 20.0)
            .max(160.0);
        let total_w = eval_w + side;
        let total_h = 2.0 * bar_h + side + nav_h + all_h + 12.0;
        let origin = Pos2::new(
            full.center().x - total_w / 2.0,
            full.top() + ((full.height() - total_h) / 2.0).max(0.0),
        );
        let x0 = origin.x + eval_w;
        let top_bar = Rect::from_min_size(Pos2::new(x0, origin.y), Vec2::new(side, bar_h));
        let board = Rect::from_min_size(Pos2::new(x0, top_bar.bottom() + 2.0), Vec2::splat(side));
        let bottom_bar = Rect::from_min_size(Pos2::new(x0, board.bottom() + 4.0), Vec2::new(side, bar_h));
        let nav = Rect::from_min_size(Pos2::new(x0, bottom_bar.bottom() + 4.0), Vec2::new(side, nav_h));
        let all = Rect::from_min_size(nav.left_bottom(), Vec2::new(side, all_h));
        ui.allocate_rect(full, Sense::hover());

        let bottom = self.bottom_color();
        self.player_bar(ui, top_bar, !bottom);
        self.board_ui(ui, board);
        self.player_bar(ui, bottom_bar, bottom);
        if self.settings.show_eval_bar {
            let r = Rect::from_min_size(Pos2::new(origin.x, board.top()), Vec2::new(14.0, side));
            self.eval_bar(&ui.painter().clone(), r);
        }
        self.nav_row(ui, nav);
        self.all_moves_row(ui, all);

        if let Some((msg, at)) = &self.toast {
            if at.elapsed() < Duration::from_secs(5) {
                let g = ui
                    .painter()
                    .layout(msg.clone(), FontId::proportional(14.0), Color32::WHITE, side - 40.0);
                let r = Rect::from_center_size(
                    board.center_top() + Vec2::new(0.0, 46.0),
                    g.size() + Vec2::new(24.0, 14.0),
                );
                ui.painter()
                    .rect_filled(r, 8.0, Color32::from_rgba_unmultiplied(30, 90, 160, 230));
                ui.painter().galley(r.min + Vec2::new(12.0, 7.0), g, Color32::WHITE);
                ui.ctx().request_repaint_after(Duration::from_millis(250));
            } else {
                self.toast = None;
            }
        }
    }

    // -----------------------------------------------------------------------
    // Position editor
    // -----------------------------------------------------------------------

    fn editor_ui(&mut self, ui: &mut egui::Ui) {
        let mut start: Option<(Chess, Color)> = None;
        let mut close = false;
        let flipped = self.flipped;
        let theme_squares = |app: &ChessApp, painter: &egui::Painter, board: Rect, bottom: Color| {
            app.paint_squares(painter, board, bottom)
        };
        let Some(mut ed) = self.editor.take() else { return };

        ui.heading("Set up a position");
        ui.label(
            "Pick a piece below, then click squares to place it. Click a piece again (or right-click) to remove it.",
        );
        ui.add_space(4.0);
        // Palette
        ui.horizontal_wrapped(|ui| {
            for color in [Color::White, Color::Black] {
                for role in [
                    Role::King,
                    Role::Queen,
                    Role::Rook,
                    Role::Bishop,
                    Role::Knight,
                    Role::Pawn,
                ] {
                    let piece = Piece { color, role };
                    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(42.0), Sense::click());
                    let on = ed.brush == Some(piece);
                    ui.painter().rect_filled(
                        rect,
                        6.0,
                        if on {
                            Color32::from_rgb(90, 140, 220)
                        } else {
                            Color32::from_gray(150)
                        },
                    );
                    paint_piece(ui.painter(), rect.center(), 34.0, role, color);
                    if resp.clicked() {
                        ed.brush = Some(piece);
                    }
                }
                ui.add_space(8.0);
            }
            if ui.selectable_label(ed.brush.is_none(), "Eraser").clicked() {
                ed.brush = None;
            }
        });

        let avail = ui.available_size();
        let side = (avail.y - 120.0).min(avail.x - 20.0).max(160.0);
        let (board, resp) = ui.allocate_exact_size(Vec2::splat(side), Sense::click());
        let bottom = if flipped { !ed.play_as } else { ed.play_as };
        let painter = ui.painter_at(board);
        theme_squares(self, &painter, board, bottom);
        let s = side / 8.0;
        for i in 0..64u32 {
            let sq = Square::new(i);
            if let Some(p) = ed.board.piece_at(sq) {
                paint_piece(
                    &painter,
                    Self::square_rect(board, sq, bottom).center(),
                    s * 0.82,
                    p.role,
                    p.color,
                );
            }
        }
        if resp.clicked() {
            if let Some(sq) = resp
                .interact_pointer_pos()
                .and_then(|p| self.square_at(board, p, bottom))
            {
                ed.click(sq);
            }
        }
        if resp.secondary_clicked() {
            if let Some(sq) = resp
                .interact_pointer_pos()
                .and_then(|p| self.square_at(board, p, bottom))
            {
                ed.board.discard_piece_at(sq);
                ed.fen_text = ed.fen();
            }
        }

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label("Side to move:");
            if ui.radio_value(&mut ed.turn, Color::White, "White").changed()
                | ui.radio_value(&mut ed.turn, Color::Black, "Black").changed()
            {
                ed.fen_text = ed.fen();
            }
            ui.separator();
            ui.label("You play:");
            ui.radio_value(&mut ed.play_as, Color::White, "White");
            ui.radio_value(&mut ed.play_as, Color::Black, "Black");
            ui.separator();
            if ui.button("Starting position").clicked() {
                ed.board = Board::default();
                ed.turn = Color::White;
                ed.fen_text = ed.fen();
            }
            if ui.button("Clear board").clicked() {
                ed.board = Board::empty();
                ed.fen_text = ed.fen();
            }
            if ui.button("Flip").clicked() {
                self.flipped = !self.flipped;
            }
        });
        ui.horizontal(|ui| {
            ui.label("FEN:");
            let r = ui.add(
                egui::TextEdit::singleline(&mut ed.fen_text)
                    .desired_width(420.0)
                    .font(egui::TextStyle::Monospace),
            );
            if r.lost_focus() || ui.button("Use FEN").clicked() {
                match ed.fen_text.trim().parse::<Fen>() {
                    Ok(f) => {
                        let setup = f.as_setup();
                        ed.board = setup.board.clone();
                        ed.turn = setup.turn;
                        ed.fen_error = None;
                    }
                    Err(e) => ed.fen_error = Some(format!("Couldn't read that FEN: {e}")),
                }
            }
        });
        let check = editor_position(&ed.board, ed.turn);
        if let Some(e) = &ed.fen_error {
            ui.colored_label(RED, e);
        } else if let Err(e) = &check {
            ui.colored_label(RED, e);
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    check.is_ok(),
                    egui::Button::new(RichText::new("Play this position").strong()),
                )
                .clicked()
            {
                if let Ok(p) = &check {
                    start = Some((p.clone(), ed.play_as));
                }
            }
            if ui.button("Cancel").clicked() {
                close = true;
            }
            ui.weak(format!(
                "Claude plays at level {} ({}) — change it in New game.",
                self.settings.level,
                self.settings.personality.name()
            ));
        });

        if let Some((pos, human)) = start {
            self.start_game(pos, human);
        } else if !close {
            self.editor = Some(ed);
        }
    }

    // -----------------------------------------------------------------------
    // Dialogs
    // -----------------------------------------------------------------------

    fn promotion_ui(&mut self, ctx: &egui::Context) {
        let Some(options) = self.promotion.clone() else { return };
        let mut chosen = None;
        let mut cancel = false;
        let theme_light = self.theme().light;
        let resp = egui::Modal::new(
            #[allow(deprecated)]
            egui::Id::new("promotion"),
        )
        .show(ctx, |ui| {
            ui.heading("Promote pawn to:");
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                for role in [Role::Queen, Role::Rook, Role::Bishop, Role::Knight] {
                    if let Some(m) = options.iter().find(|m| m.promotion() == Some(role)) {
                        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(64.0), Sense::click());
                        let bg = if resp.hovered() {
                            Color32::from_gray(200)
                        } else {
                            theme_light
                        };
                        ui.painter().rect_filled(rect, 6.0, bg);
                        paint_piece(ui.painter(), rect.center(), 54.0, role, self.human);
                        if resp.clicked() {
                            chosen = Some(*m);
                        }
                    }
                }
            });
            ui.add_space(6.0);
            if ui.button("Cancel").clicked() {
                cancel = true;
            }
        });
        if resp.should_close() && chosen.is_none() {
            cancel = true;
        }
        if let Some(m) = chosen {
            self.promotion = None;
            self.play(m, None);
        } else if cancel {
            self.promotion = None;
            self.selected = None;
        }
    }

    fn new_game_ui(&mut self, ctx: &egui::Context) {
        if !self.show_new_game {
            return;
        }
        let mut start = false;
        let mut close = false;
        let resp = egui::Modal::new(#[allow(deprecated)] egui::Id::new("new_game")).show(ctx, |ui| {
            ui.set_width(480.0);
            ui.spacing_mut().slider_width = 230.0;
            ui.heading("New game");
            ui.add_space(6.0);
            egui::Grid::new("ng").num_columns(2).spacing([12.0, 10.0]).show(ui, |ui| {
                ui.label("You play:");
                ui.horizontal(|ui| {
                    ui.radio_value(&mut self.settings.play_as, PlayAs::White, "White");
                    ui.radio_value(&mut self.settings.play_as, PlayAs::Black, "Black");
                    ui.radio_value(&mut self.settings.play_as, PlayAs::Random, "Random");
                });
                ui.end_row();

                ui.label("Difficulty:");
                ui.add(
                    egui::Slider::new(&mut self.settings.level, level::MIN_LEVEL..=level::MAX_LEVEL)
                        .step_by(level::STEP as f64)
                        .clamping(egui::SliderClamping::Always),
                );
                ui.end_row();

                ui.label("");
                ui.add(egui::Label::new(RichText::new(level::plan(self.settings.level).summary()).weak()).wrap());
                ui.end_row();

                ui.label("Claude's style:");
                egui::ComboBox::from_id_salt("pers")
                    .selected_text(self.settings.personality.name())
                    .width(240.0)
                    .show_ui(ui, |ui| {
                        for p in Personality::ALL {
                            ui.selectable_value(&mut self.settings.personality, p, p.name());
                        }
                    });
                ui.end_row();

                ui.label("Time control:");
                let tc_name = TIME_CONTROLS.get(self.settings.time_control).map(|t| t.name).unwrap_or("No clock");
                egui::ComboBox::from_id_salt("tc").selected_text(tc_name).width(240.0).show_ui(ui, |ui| {
                    for (i, tc) in TIME_CONTROLS.iter().enumerate() {
                        ui.selectable_value(&mut self.settings.time_control, i, tc.name);
                    }
                });
                ui.end_row();

                ui.label("");
                ui.add_enabled(
                    self.settings.time_control != 0,
                    egui::Checkbox::new(&mut self.settings.claude_on_clock, "Claude's clock runs too"),
                )
                .on_hover_text("Claude can take a minute or more per move at high levels, so by default only your time counts.");
                ui.end_row();

                ui.label("Show all moves:");
                ui.horizontal(|ui| self.all_moves_switches(ui));
                ui.end_row();
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.button(RichText::new("Start game").strong()).clicked() {
                    start = true;
                }
                if ui.button("Cancel").clicked() {
                    close = true;
                }
            });
        });
        if resp.should_close() {
            close = true;
        }
        self.settings.level = level::clamp_level(self.settings.level as i64);
        if start {
            self.show_new_game = false;
            self.new_game();
        } else if close {
            self.show_new_game = false;
        }
    }

    fn paste_ui(&mut self, ctx: &egui::Context) {
        let Some((mut text, mut err)) = self.paste.take() else {
            return;
        };
        let mut done = false;
        let mut cancel = false;
        let resp = egui::Modal::new(
            #[allow(deprecated)]
            egui::Id::new("paste"),
        )
        .show(ctx, |ui| {
            ui.set_width(520.0);
            ui.heading("Load a game (PGN)");
            ui.label("Paste a game in PGN below. You can also drop a .pgn file onto the window.");
            egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut text)
                        .desired_rows(10)
                        .desired_width(f32::INFINITY)
                        .font(egui::TextStyle::Monospace),
                );
            });
            if let Some(e) = &err {
                ui.colored_label(RED, e);
            }
            ui.horizontal(|ui| {
                if ui.button(RichText::new("Load").strong()).clicked() {
                    done = true;
                }
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
            });
        });
        if resp.should_close() && !done {
            cancel = true;
        }
        if done {
            match self.load_pgn_text(&text) {
                Ok(()) => return,
                Err(e) => err = Some(e),
            }
        }
        if !cancel {
            self.paste = Some((text, err));
        }
    }

    // -----------------------------------------------------------------------
    // Side panel
    // -----------------------------------------------------------------------

    fn side_panel(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 1.0;
            for (t, name) in [
                (Tab::Game, "Game"),
                (Tab::History, "History"),
                (Tab::Chat, "Chat"),
                (Tab::Review, "Review"),
                (Tab::Stats, "Stats"),
                (Tab::Settings, "Settings"),
            ] {
                ui.selectable_value(&mut self.tab, t, name);
            }
        });
        ui.separator();
        match self.tab {
            Tab::Game => self.game_tab(ui),
            Tab::History => self.history_tab(ui),
            Tab::Chat => self.chat_tab(ui),
            Tab::Review => self.review_tab(ui),
            Tab::Stats => self.stats_tab(ui),
            Tab::Settings => self.settings_tab(ui),
        }
    }

    fn status_text(&self) -> RichText {
        if let Some(r) = &self.game.result {
            RichText::new(&r.text).strong().size(18.0)
        } else if self.editor.is_some() {
            RichText::new("Setting up a position").size(16.0)
        } else if self.move_job.is_some() {
            RichText::new("Claude is thinking…").size(16.0)
        } else if self.game.pos().turn() == self.human {
            RichText::new(if self.game.pos().is_check() {
                "Your move — you are in check!"
            } else {
                "Your move"
            })
            .size(16.0)
        } else {
            RichText::new("Claude's move").size(16.0)
        }
    }

    fn game_tab(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        ui.horizontal(|ui| {
            if self.move_job.is_some() {
                ui.spinner();
            }
            ui.label(self.status_text());
        });
        if let Some(job) = &self.move_job {
            let plan = level::plan(self.level);
            ui.weak(format!(
                "{} s · {} · {}",
                job.started.elapsed().as_secs(),
                level::model_label(&ai::request_for(&plan, &self.settings.model).model),
                format_args!("{} thinking", plan.effort)
            ));
        }
        if let Some(err) = self.claude_error.clone() {
            ui.colored_label(RED, err);
            if ui.button("Retry").clicked() {
                if self.claude_path.is_none() {
                    self.claude_path = claude::find_claude();
                }
                self.claude_error = None;
            }
        }
        if let Some(note) = &self.note {
            ui.colored_label(AMBER, note);
        }
        if !self.shown_comment().is_empty() {
            ui.add_space(4.0);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Claude says:").strong());
                ui.label(RichText::new(self.shown_comment()).italics());
            });
        }
        if let Some((e, ply)) = self.shown_eval() {
            let who = match e.bar_value() {
                v if v > 0.3 => "White is better",
                v if v < -0.3 => "Black is better",
                _ => "about equal",
            };
            ui.weak(format!(
                "Claude's evaluation: {} ({who}, after move {})",
                e.label(),
                game::move_label(self.game.start_ply() + ply.saturating_sub(1)).trim_end_matches('.')
            ));
        }

        // Hint
        ui.add_space(4.0);
        let hint_busy = matches!(self.coach_job, Some((CoachKind::Hint, _)));
        ui.horizontal(|ui| {
            let can_hint = self.can_move_now() && self.coach_job.is_none();
            if ui
                .add_enabled(can_hint, egui::Button::new("Hint"))
                .on_hover_text("Ask Claude to suggest a move for you and explain it")
                .clicked()
            {
                self.ask_hint(&ctx);
            }
            if hint_busy {
                ui.spinner();
                ui.weak("Claude is looking for a good move…");
            }
        });
        if let Some(e) = &self.coach_error {
            if self.tab == Tab::Game {
                ui.colored_label(RED, e);
            }
        }
        if let Some(h) = &self.hint {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                match &h.san {
                    Some(s) => ui.label(RichText::new(format!("Hint: {s}")).strong().color(HINT)),
                    None => ui.label(RichText::new("Hint").strong()),
                };
                ui.label(&h.why);
            });
        }

        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            if ui.button("New game…").on_hover_text("Ctrl+N").clicked() {
                self.show_new_game = true;
            }
            let can_undo = !self.game.moves.is_empty() && self.editor.is_none();
            if ui
                .add_enabled(can_undo, egui::Button::new("Undo"))
                .on_hover_text("Take back your last move (Ctrl+Z)")
                .clicked()
            {
                self.undo();
            }
            if ui
                .add_enabled(
                    self.game.result.is_none() && self.editor.is_none(),
                    egui::Button::new("Resign"),
                )
                .clicked()
            {
                self.resign();
            }
            if ui.button("Edit position…").clicked() {
                if let Some(p) = self.move_job.take() {
                    p.cancel();
                }
                self.game_id += 1;
                self.editor = Some(Editor::from_position(self.shown_position(), self.human));
                self.flipped = false;
            }
        });
        ui.horizontal_wrapped(|ui| {
            if ui.button("Save PGN").clicked() {
                self.save_pgn();
            }
            if ui.button("Open PGN").clicked() {
                self.open_pgn();
            }
            if ui.button("Paste PGN").clicked() {
                self.paste = Some((String::new(), None));
            }
            if ui.button("Copy PGN").clicked() {
                ctx.copy_text(self.pgn_text());
                self.toast("Game copied as PGN.");
            }
            if ui.button("Copy FEN").clicked() {
                ctx.copy_text(fen(self.shown_position()));
                self.toast("Position copied as FEN.");
            }
        });

        self.all_moves_list(ui);
        ui.add_space(6.0);
        ui.separator();
        ui.horizontal(|ui| {
            ui.label(RichText::new("Moves").strong());
            if let Some(o) = &self.opening {
                ui.weak(format!("{} {}", o.eco, o.name));
            }
        });
        let raw_h = if self.last_raw.is_empty() { 0.0 } else { 30.0 };
        let current = self.view_index();
        let start_ply = self.game.start_ply();
        let mut jump: Option<usize> = None;
        egui::ScrollArea::vertical()
            .max_height((ui.available_height() - raw_h - 8.0).max(80.0))
            .auto_shrink([false, true])
            .stick_to_bottom(self.is_live())
            .show(ui, |ui| {
                egui::Grid::new("moves")
                    .num_columns(3)
                    .spacing([10.0, 2.0])
                    .min_col_width(70.0)
                    .show(ui, |ui| {
                        let first_black = start_ply % 2 == 1;
                        let mut i = 0;
                        let n = self.game.moves.len();
                        while i < n {
                            let ply = start_ply + i;
                            ui.weak(format!("{}.", ply / 2 + 1));
                            let mut cell = |ui: &mut egui::Ui, idx: usize| {
                                let m = &self.game.moves[idx];
                                let selected = current == idx + 1;
                                let mut r = ui.selectable_label(selected, RichText::new(&m.san).monospace());
                                if let Some(c) = &m.comment {
                                    r = r.on_hover_text(format!("Claude: {c}"));
                                }
                                if r.clicked() {
                                    jump = Some(idx + 1);
                                }
                            };
                            if i == 0 && first_black {
                                ui.weak("…");
                                cell(ui, 0);
                                i += 1;
                            } else {
                                cell(ui, i);
                                if i + 1 < n {
                                    cell(ui, i + 1);
                                } else {
                                    ui.label("");
                                }
                                i += 2;
                            }
                            ui.end_row();
                        }
                    });
            });
        if let Some(j) = jump {
            self.go_to(j);
        }
        if !self.last_raw.is_empty() {
            ui.collapsing("Claude's full last answer", |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("raw")
                    .max_height(200.0)
                    .show(ui, |ui| {
                        ui.label(RichText::new(self.last_raw.trim()).small());
                    });
            });
        }
    }

    fn history_tab(&mut self, ui: &mut egui::Ui) {
        let n = self.history.entries().len();
        ui.label(RichText::new("Your games").strong());
        if n == 0 {
            ui.weak("Every game you play is saved here, move by move. Make your first move to start one.");
        } else {
            ui.horizontal(|ui| {
                ui.weak(format!("{n} saved on this computer"));
                if n > 1 && ui.small_button("Copy all as PGN").clicked() {
                    let all: Vec<&str> = self.history.entries().iter().map(|e| e.text.as_str()).collect();
                    ui.ctx().copy_text(all.join("\n"));
                    self.toast("All your games copied as PGN.");
                }
            });
        }
        if let Some(e) = &self.history.error {
            ui.colored_label(RED, e);
        }
        ui.add_space(4.0);
        let (mut open, mut delete, mut copied) = (None, None, false);
        egui::ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| {
            for e in self.history.entries() {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let (tag, col) = match e.outcome {
                        Outcome::Won => ("Won", GREEN),
                        Outcome::Lost => ("Lost", RED),
                        Outcome::Drawn => ("Draw", ui.visuals().text_color()),
                        Outcome::Unfinished => ("Unfinished", AMBER),
                    };
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(tag).strong().color(col));
                        if e.id == self.started && !self.unsaved {
                            ui.weak("on the board");
                        }
                    });
                    ui.label(e.opening.as_deref().unwrap_or("No named opening"));
                    let moves = e.full_moves();
                    ui.weak(format!(
                        "{} · {} · Level {} · {moves} move{}",
                        e.date(),
                        color_name(e.human),
                        e.level,
                        if moves == 1 { "" } else { "s" }
                    ));
                    if let Some(n) = e.from_ply {
                        ui.weak(format!("Second try from move {}", n.div_ceil(2)));
                    }
                    ui.horizontal(|ui| {
                        if self.confirm_delete == Some(e.id) {
                            ui.label("Delete this game?");
                            if ui.button("Yes, delete").clicked() {
                                delete = Some(e.id);
                                self.confirm_delete = None;
                            }
                            if ui.button("No").clicked() {
                                self.confirm_delete = None;
                            }
                            return;
                        }
                        let label = if e.outcome == Outcome::Unfinished {
                            "Continue"
                        } else {
                            "Replay"
                        };
                        if ui.button(label).clicked() {
                            open = Some(e.id);
                        }
                        if ui.button("Copy PGN").clicked() {
                            ui.ctx().copy_text(e.text.clone());
                            copied = true;
                        }
                        if ui.button("Delete…").clicked() {
                            self.confirm_delete = Some(e.id);
                        }
                    });
                });
            }
        });
        if copied {
            self.toast("Game copied as PGN.");
        }
        if let Some(id) = delete {
            self.delete_saved(id);
        }
        if let Some(id) = open {
            self.open_saved(id);
        }
    }

    fn chat_tab(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        ui.label(RichText::new("Chat with Claude").strong());
        ui.weak("Ask about the position, a move, or Claude's plans.");
        ui.add_space(4.0);
        let input_h = 64.0;
        egui::ScrollArea::vertical()
            .max_height((ui.available_height() - input_h).max(100.0))
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                if self.chat.is_empty() && self.chat_pending.is_none() {
                    ui.weak("No messages yet.");
                }
                for (q, a) in &self.chat {
                    ui.label(RichText::new(format!("You: {q}")).strong());
                    ui.label(format!("Claude: {a}"));
                    ui.add_space(6.0);
                }
                if let Some(q) = &self.chat_pending {
                    ui.label(RichText::new(format!("You: {q}")).strong());
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.weak("Claude is writing…");
                    });
                }
            });
        ui.separator();
        let busy = self.coach_job.is_some();
        ui.horizontal(|ui| {
            let r = ui.add_enabled(
                !busy,
                egui::TextEdit::singleline(&mut self.chat_input)
                    .hint_text("Type a question…")
                    .desired_width(ui.available_width() - 60.0),
            );
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (ui.add_enabled(!busy, egui::Button::new("Send")).clicked() || enter) && !busy {
                self.send_chat(&ctx);
            }
        });
        if busy && !matches!(self.coach_job, Some((CoachKind::Chat, _))) {
            ui.weak("Claude is busy with a hint or review; try again in a moment.");
        }
        if !self.chat.is_empty() && ui.small_button("Clear chat").clicked() {
            self.chat.clear();
        }
    }

    fn review_tab(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        ui.label(RichText::new("Game review").strong());
        let finished = self.game.result.is_some();
        let enough = self.game.moves.len() >= 2;
        let busy = matches!(self.coach_job, Some((CoachKind::Review, _)));
        ui.horizontal(|ui| {
            let label = if finished {
                "Review this game with Claude"
            } else {
                "Review the game so far"
            };
            if ui
                .add_enabled(enough && self.coach_job.is_none(), egui::Button::new(label))
                .clicked()
            {
                self.ask_review(&ctx);
            }
            if busy {
                ui.spinner();
                ui.weak("Claude is reviewing…");
            }
        });
        if !enough {
            ui.weak("Play a few moves first.");
        }
        if let Some(e) = &self.coach_error {
            ui.colored_label(RED, e);
        }
        let mut jump = None;
        let mut retry = None;
        if let Some(r) = &self.review {
            ui.add_space(6.0);
            egui::ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| {
                if !r.summary.is_empty() {
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(&r.summary);
                    });
                    ui.add_space(4.0);
                }
                for item in &r.items {
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            let (tag, col) = match item.kind {
                                ReviewKind::Best => ("Best move", GREEN),
                                ReviewKind::Mistake => ("Mistake", RED),
                            };
                            ui.label(RichText::new(tag).strong().color(col));
                            ui.label(RichText::new(&item.label).monospace());
                            if let Some(i) = item.move_index {
                                if ui.small_button("Show").clicked() {
                                    jump = Some(i + 1);
                                }
                                if item.kind == ReviewKind::Mistake
                                    && ui
                                        .small_button("Retry")
                                        .on_hover_text("Play on from just before this move")
                                        .clicked()
                                {
                                    retry = Some(i);
                                }
                            }
                        });
                        if let Some(b) = &item.better {
                            ui.label(format!("Better: {b}"));
                        }
                        if !item.text.is_empty() {
                            ui.label(&item.text);
                        }
                    });
                }
                if r.items.is_empty() && r.summary.is_empty() {
                    ui.label(r.raw.trim());
                } else {
                    ui.collapsing("Claude's full review", |ui| {
                        ui.label(RichText::new(r.raw.trim()).small());
                    });
                }
            });
        }
        if let Some(j) = jump {
            self.go_to(j);
        }
        if let Some(i) = retry {
            self.play_from(i);
        }
        ui.add_space(8.0);
        ui.weak(
            "Step through any game with ◀ ▶ under the board, the arrow keys, or by clicking a move in the Game tab.",
        );
    }

    fn stats_tab(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Your results by difficulty").strong());
        if self.settings.stats.is_empty() {
            ui.weak("No finished games yet.");
        } else {
            let mut total = Record::default();
            egui::Grid::new("stats")
                .striped(true)
                .num_columns(6)
                .spacing([14.0, 4.0])
                .show(ui, |ui| {
                    for h in ["Level", "Games", "Won", "Lost", "Drawn", "Score"] {
                        ui.label(RichText::new(h).strong());
                    }
                    ui.end_row();
                    for (lvl, r) in &self.settings.stats {
                        ui.label(lvl.to_string());
                        ui.label(r.games().to_string());
                        ui.colored_label(GREEN, r.wins.to_string());
                        ui.colored_label(RED, r.losses.to_string());
                        ui.label(r.draws.to_string());
                        ui.label(format!("{:.0}%", r.score()));
                        ui.end_row();
                        total.wins += r.wins;
                        total.losses += r.losses;
                        total.draws += r.draws;
                    }
                    ui.label(RichText::new("All").strong());
                    ui.label(total.games().to_string());
                    ui.label(total.wins.to_string());
                    ui.label(total.losses.to_string());
                    ui.label(total.draws.to_string());
                    ui.label(format!("{:.0}%", total.score()));
                    ui.end_row();
                });
            ui.add_space(8.0);
            if self.confirm_reset_stats {
                ui.horizontal(|ui| {
                    ui.label("Delete all stats?");
                    if ui.button("Yes, reset").clicked() {
                        self.settings.stats.clear();
                        self.confirm_reset_stats = false;
                    }
                    if ui.button("No").clicked() {
                        self.confirm_reset_stats = false;
                    }
                });
            } else if ui.small_button("Reset stats…").clicked() {
                self.confirm_reset_stats = true;
            }
        }
        ui.add_space(6.0);
        ui.weak("Each finished game counts once, at the level it was played. Loaded games don't count.");
    }

    fn settings_tab(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.label(RichText::new("Look").strong());
            egui::ComboBox::from_label("Board")
                .selected_text(self.theme().name)
                .show_ui(ui, |ui| {
                    for (i, t) in BOARD_THEMES.iter().enumerate() {
                        ui.selectable_value(&mut self.settings.board_theme, i, t.name);
                    }
                });
            ui.checkbox(&mut self.settings.dark_mode, "Dark window theme");
            ui.checkbox(&mut self.settings.three_d, "3D board");
            ui.checkbox(&mut self.settings.show_coords, "Show coordinates");
            ui.checkbox(&mut self.settings.show_legal, "Show legal moves");
            ui.checkbox(&mut self.settings.show_eval_bar, "Show evaluation bar");
            ui.checkbox(&mut self.settings.animate, "Animate moves");
            ui.checkbox(&mut self.settings.sound, "Sounds");
            if cfg!(not(windows)) {
                ui.weak("(Sounds play on Windows only.)");
            }
            ui.add_space(8.0);
            ui.label(RichText::new("Claude").strong());
            let current = MOVE_MODELS
                .iter()
                .find(|(id, _)| *id == self.settings.model)
                .map(|(_, n)| *n)
                .unwrap_or("Custom");
            egui::ComboBox::from_label("Model for Claude's moves")
                .selected_text(current)
                .show_ui(ui, |ui| {
                    for (id, name) in MOVE_MODELS {
                        ui.selectable_value(&mut self.settings.model, id.to_string(), *name);
                    }
                });
            ui.weak("Auto picks Haiku up to level 30, Sonnet 5.6 for 35–65 and Opus 5.6 from 70.");
            let current = COACH_MODELS
                .iter()
                .find(|(id, _)| *id == self.settings.coach_model)
                .map(|(_, n)| *n)
                .unwrap_or("Custom");
            egui::ComboBox::from_label("Model for hints, chat and reviews")
                .selected_text(current)
                .show_ui(ui, |ui| {
                    for (id, name) in COACH_MODELS {
                        ui.selectable_value(&mut self.settings.coach_model, id.to_string(), *name);
                    }
                });
            ui.add_space(8.0);
            ui.label(RichText::new("Other").strong());
            ui.checkbox(
                &mut self.settings.resume_last_game,
                "Resume an unfinished game when the app starts",
            );
            ui.checkbox(&mut self.settings.remember_games, "Claude remembers my past games")
                .on_hover_text("Claude sees your recent games when it picks a move or answers in Chat.");
            match &self.claude_path {
                Some(p) => ui.weak(format!("Claude CLI: {}", p.display())),
                None => ui.colored_label(RED, "Claude CLI not found on PATH"),
            };
            if ui.small_button("Look for the Claude CLI again").clicked() {
                self.claude_path = claude::find_claude();
            }
            if let Some(d) = settings::dir() {
                ui.weak(format!("Settings, stats and games: {}", d.display()));
            }
            ui.add_space(8.0);
            ui.label(RichText::new("Keyboard").strong());
            ui.weak(
                "← → step through moves · Home / End · F flip board · Ctrl+Z undo · Ctrl+N new game · Esc deselect",
            );
        });
    }

    fn handle_keys(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() || self.editor.is_some() {
            return;
        }
        let (left, right, home, end, flip, undo, new, esc) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::ArrowLeft),
                i.key_pressed(egui::Key::ArrowRight),
                i.key_pressed(egui::Key::Home),
                i.key_pressed(egui::Key::End),
                i.key_pressed(egui::Key::F) && !i.modifiers.command,
                i.key_pressed(egui::Key::Z) && i.modifiers.command,
                i.key_pressed(egui::Key::N) && i.modifiers.command,
                i.key_pressed(egui::Key::Escape),
            )
        });
        if left {
            self.step(-1);
        }
        if right {
            self.step(1);
        }
        if home {
            self.go_to(0);
        }
        if end {
            self.go_to(self.game.moves.len());
        }
        if flip {
            self.flipped = !self.flipped;
        }
        if undo && !self.game.moves.is_empty() {
            self.undo();
        }
        if new {
            self.show_new_game = true;
        }
        if esc {
            self.selected = None;
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        for f in dropped {
            let name = f
                .path()
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let text = f.bytes().map(|b| String::from_utf8_lossy(&b).into_owned());
            match text.and_then(|t| self.load_pgn_text(&t)) {
                Ok(()) => {}
                Err(e) => self.toast(format!("Couldn't load {name}: {e}")),
            }
            break;
        }
    }
}

impl Drop for ChessApp {
    /// When the window closes mid-request, give the workers a moment to kill the CLI process.
    fn drop(&mut self) {
        let mut any = false;
        if let Some(p) = self.move_job.take() {
            p.cancel();
            any = true;
        }
        if let Some((_, p)) = self.coach_job.take() {
            p.cancel();
            any = true;
        }
        if any {
            std::thread::sleep(Duration::from_millis(500));
        }
    }
}

impl eframe::App for ChessApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.applied_dark != Some(self.settings.dark_mode) {
            ctx.set_visuals(if self.settings.dark_mode {
                egui::Visuals::dark()
            } else {
                egui::Visuals::light()
            });
            self.applied_dark = Some(self.settings.dark_mode);
        }
        self.poll_claude();
        self.check_clock();
        if self.claude_to_move() && self.move_job.is_none() && self.claude_error.is_none() {
            self.start_claude(&ctx);
        }
        if self.move_job.is_some() || self.coach_job.is_some() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        if self.clock.as_ref().is_some_and(|c| c.running().is_some()) && self.game.result.is_none() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        self.handle_keys(&ctx);
        self.handle_dropped_files(&ctx);
        self.update_opening();

        egui::Panel::right("side")
            .resizable(true)
            .default_size(360.0)
            .min_size(290.0)
            .show(ui, |ui| self.side_panel(ui));
        egui::CentralPanel::default().show(ui, |ui| self.central_ui(ui));
        self.promotion_ui(&ctx);
        self.new_game_ui(&ctx);
        self.paste_ui(&ctx);

        self.autosave();
        self.save_settings_if_changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shakmaty::uci::UciMove;

    fn app() -> ChessApp {
        ChessApp::with_settings(Settings::default(), false)
    }

    fn pos_from(fen: &str) -> Chess {
        let fen: Fen = fen.parse().unwrap();
        fen.into_position(CastlingMode::Standard).unwrap()
    }

    fn app_from(fen: &str) -> ChessApp {
        let mut a = app();
        let pos = pos_from(fen);
        let human = pos.turn();
        a.start_game(pos, human);
        a
    }

    fn mv(pos: &Chess, u: &str) -> Move {
        u.parse::<UciMove>().unwrap().to_move(pos).unwrap()
    }

    #[test]
    fn all_moves_follow_the_switches_and_the_shown_position() {
        let mut a = app();
        let count = |a: &mut ChessApp| {
            a.update_reach();
            let w = a.reach.iter().filter(|m| m.color == Color::White).count();
            (w, a.reach.len() - w)
        };
        assert_eq!(count(&mut a), (0, 0));
        a.settings.all_white = true;
        assert_eq!(count(&mut a), (20, 0));
        play_uci(&mut a, "e2e4");
        assert_eq!(count(&mut a), (30, 0));
        a.settings.all_black = true;
        assert_eq!(count(&mut a), (30, 20));
        a.settings.all_white = false;
        assert_eq!(count(&mut a), (0, 20));
        a.settings.all_white = true;
        a.go_to(0);
        assert_eq!(count(&mut a), (20, 20));
    }

    fn play_uci(a: &mut ChessApp, u: &str) {
        let m = mv(a.game.pos(), u);
        a.play(m, None);
    }

    #[test]
    fn detects_mate() {
        let mut a = app();
        for u in ["f2f3", "e7e5", "g2g4", "d8h4"] {
            play_uci(&mut a, u);
        }
        assert_eq!(a.game.result.as_ref().unwrap().text, "Checkmate — Black wins");
        assert_eq!(a.game.result.as_ref().unwrap().winner, Some(Color::Black));
    }

    #[test]
    fn promotion_click_offers_four_choices() {
        let mut a = app_from("8/4P3/8/8/8/8/k7/4K3 w - - 0 1");
        a.human_click(Square::E7);
        assert_eq!(a.selected, Some(Square::E7));
        a.human_click(Square::E8);
        let opts = a.promotion.as_ref().expect("promotion choice expected");
        assert_eq!(opts.len(), 4);
        let mut roles: Vec<Role> = opts.iter().filter_map(|m| m.promotion()).collect();
        roles.sort();
        assert_eq!(roles, vec![Role::Knight, Role::Bishop, Role::Rook, Role::Queen]);
        // Nothing was played yet, and further clicks are ignored while choosing.
        assert!(a.game.moves.is_empty());
        a.human_click(Square::E1);
        assert!(a.game.moves.is_empty());
    }

    #[test]
    fn castling_by_clicking_king_then_rook() {
        let mut a = app_from("r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1");
        a.human_click(Square::E1);
        a.human_click(Square::H1);
        assert_eq!(a.game.moves.len(), 1);
        assert_eq!(a.game.moves[0].san, "O-O");
        assert_eq!(
            a.game.pos().board().piece_at(Square::G1).map(|p| p.role),
            Some(Role::King)
        );
        assert_eq!(
            a.game.pos().board().piece_at(Square::F1).map(|p| p.role),
            Some(Role::Rook)
        );
        // The highlighted squares use the UCI (king) target.
        assert_eq!(a.game.moves[0].from, Some(Square::E1));
        assert_eq!(a.game.moves[0].to, Square::G1);
    }

    #[test]
    fn castling_queenside_by_clicking_king_target() {
        let mut a = app_from("r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1");
        a.human_click(Square::E1);
        a.human_click(Square::C1);
        assert_eq!(a.game.moves.len(), 1);
        assert_eq!(a.game.moves[0].san, "O-O-O");
    }

    #[test]
    fn drag_and_drop_moves() {
        let mut a = app();
        a.human_drag(Square::E2, Square::E4);
        assert_eq!(a.game.moves.len(), 1);
        assert_eq!(a.game.moves[0].san, "e4");
        // Black (Claude) to move: dragging does nothing.
        a.human_drag(Square::E7, Square::E5);
        assert_eq!(a.game.moves.len(), 1);
        // An illegal drop leaves the piece selected.
        let mut a = app();
        a.human_drag(Square::E2, Square::E5);
        assert!(a.game.moves.is_empty());
        assert_eq!(a.selected, Some(Square::E2));
    }

    #[test]
    fn threefold_repetition_by_shuffling_knights() {
        let mut a = app();
        let shuffle = ["g1f3", "g8f6", "f3g1", "f6g8"];
        for (i, u) in shuffle.iter().chain(shuffle.iter()).enumerate() {
            assert!(a.game.result.is_none(), "game ended early after {i} plies");
            play_uci(&mut a, u);
        }
        assert_eq!(
            a.game.result.as_ref().map(|r| r.text.as_str()),
            Some("Draw by threefold repetition")
        );
        // The draw is counted once in the stats.
        assert_eq!(a.settings.stats.get(&a.level).map(|r| r.draws), Some(1));
    }

    #[test]
    fn repetition_key_ignores_move_counters() {
        let a = pos_from("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
        let b = pos_from("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 4 3");
        assert_eq!(game::repetition_key(&a), game::repetition_key(&b));
        let c = pos_from("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR b KQkq - 0 1");
        assert_ne!(game::repetition_key(&a), game::repetition_key(&c));
    }

    #[test]
    fn detects_stalemate() {
        let pos = pos_from("7k/5Q2/6K1/8/8/8/8/8 b - - 0 1");
        assert_eq!(
            game_result(&pos, &[pos.clone()]).map(|r| r.text),
            Some("Draw by stalemate".to_string())
        );
        // Reaching it through play() also ends the game.
        let mut a = app_from("7k/8/6K1/8/8/8/5Q2/8 w - - 0 1");
        assert!(a.game.result.is_none());
        play_uci(&mut a, "f2f7");
        assert_eq!(
            a.game.result.as_ref().map(|r| r.text.as_str()),
            Some("Draw by stalemate")
        );
        // And the human cannot click any more.
        a.human_click(Square::G6);
        assert!(a.selected.is_none());
    }

    #[test]
    fn detects_insufficient_material() {
        let pos = pos_from("8/8/8/4k3/8/8/8/4K3 w - - 0 1");
        assert_eq!(
            game_result(&pos, &[pos.clone()]).map(|r| r.text),
            Some("Draw — insufficient material".to_string())
        );
        let pos = pos_from("8/8/8/4k3/8/8/8/2B1K3 w - - 0 1");
        assert_eq!(
            game_result(&pos, &[pos.clone()]).map(|r| r.text),
            Some("Draw — insufficient material".to_string())
        );
        // K+R vs K is not a draw.
        let pos = pos_from("8/8/8/4k3/8/8/8/R3K3 w - - 0 1");
        assert!(game_result(&pos, &[pos.clone()]).is_none());
    }

    #[test]
    fn undo_returns_to_human_turn() {
        let mut a = app();
        for u in ["e2e4", "e7e5", "g1f3", "b8c6"] {
            play_uci(&mut a, u);
        }
        assert_eq!(a.game.moves.len(), 4);
        a.undo();
        assert_eq!(a.game.moves.len(), 2);
        assert_eq!(a.game.positions.len(), 3);
        assert_eq!(a.game.pos().turn(), Color::White);
        assert_eq!(a.game.moves[1].san, "e5");
        a.undo();
        assert!(a.game.moves.is_empty());
        assert_eq!(a.game.positions.len(), 1);
        assert_eq!(*a.game.pos(), Chess::default());
        // Undo on an empty game is a no-op.
        a.undo();
        assert!(a.game.moves.is_empty());
        assert_eq!(a.game.positions.len(), 1);
    }

    #[test]
    fn undo_while_claude_to_move_takes_back_human_move() {
        let mut a = app();
        play_uci(&mut a, "e2e4");
        let id = a.game_id;
        a.undo();
        assert!(a.game.moves.is_empty());
        assert_eq!(a.game.pos().turn(), Color::White);
        assert_ne!(a.game_id, id, "pending Claude request should be cancelled");
    }

    #[test]
    fn resign_counts_as_loss_and_undo_revives_game() {
        let mut a = app();
        a.settings.level = 35;
        a.new_game();
        play_uci(&mut a, "e2e4");
        play_uci(&mut a, "e7e5");
        a.resign();
        assert_eq!(a.game.result.as_ref().unwrap().winner, Some(Color::Black));
        assert_eq!(
            a.settings.stats[&35],
            Record {
                wins: 0,
                losses: 1,
                draws: 0
            }
        );
        a.undo();
        assert!(a.game.result.is_none());
        // Finishing again doesn't count twice.
        a.resign();
        assert_eq!(a.settings.stats[&35].losses, 1);
    }

    #[test]
    fn win_is_counted_for_human() {
        let mut a = app();
        a.settings.play_as = PlayAs::Black;
        a.settings.level = 90;
        a.new_game();
        assert_eq!(a.human, Color::Black);
        assert_eq!(a.level, 90);
        for u in ["f2f3", "e7e5", "g2g4", "d8h4"] {
            play_uci(&mut a, u);
        }
        assert_eq!(a.settings.stats[&90].wins, 1);
    }

    #[test]
    fn replay_navigation() {
        let mut a = app();
        for u in ["e2e4", "e7e5", "g1f3"] {
            play_uci(&mut a, u);
        }
        assert!(a.is_live());
        a.step(-1);
        assert_eq!(a.view, Some(2));
        assert_eq!(*a.shown_position(), a.game.positions[2]);
        a.go_to(0);
        assert_eq!(a.view_index(), 0);
        a.step(-1);
        assert_eq!(a.view_index(), 0);
        // Clicking the board while viewing history does nothing.
        a.human_click(Square::E2);
        assert!(a.selected.is_none());
        a.step(5);
        assert!(a.is_live());
        assert_eq!(a.view, None);
        // A new move always returns to the live position.
        a.go_to(1);
        play_uci(&mut a, "b8c6");
        assert!(a.is_live());
    }

    #[test]
    fn clock_flag_ends_game() {
        let mut a = app();
        a.settings.time_control = 3; // 10 min
        a.new_game();
        play_uci(&mut a, "e2e4");
        play_uci(&mut a, "e7e5");
        // Only the human's clock runs by default.
        let c = a.clock.as_mut().unwrap();
        assert!(c.is_timed(Color::White));
        assert!(!c.is_timed(Color::Black));
        c.restore(
            [Duration::ZERO, Duration::from_secs(600)],
            Color::White,
            true,
            Instant::now(),
        );
        a.check_clock();
        let end = a.game.result.as_ref().unwrap();
        assert_eq!(end.winner, Some(Color::Black));
        assert!(end.text.contains("You ran out of time"));
        assert_eq!(a.settings.stats[&a.level].losses, 1);
    }

    #[test]
    fn undo_restores_clock() {
        let mut a = app();
        a.settings.time_control = 3;
        a.settings.claude_on_clock = true;
        a.new_game();
        play_uci(&mut a, "e2e4");
        play_uci(&mut a, "e7e5");
        a.undo();
        let c = a.clock.as_ref().unwrap();
        assert_eq!(c.left(Color::White, Instant::now()), Duration::from_secs(600));
        assert_eq!(c.running(), None);
    }

    #[test]
    fn pgn_round_trip_keeps_sides_and_level() {
        let mut a = app();
        a.settings.play_as = PlayAs::Black;
        a.settings.level = 65;
        a.settings.personality = Personality::Aggressive;
        a.new_game();
        play_uci(&mut a, "e2e4");
        let m = mv(a.game.pos(), "c7c5");
        a.play(m, None);
        let text = a.pgn_text();
        assert!(text.contains("[White \"Claude (level 65, Aggressive)\"]"));
        assert!(text.contains("[Black \"You\"]"));
        let mut b = app();
        b.load_pgn_text(&text).unwrap();
        assert_eq!(b.human, Color::Black);
        assert_eq!(b.level, 65);
        assert_eq!(b.personality, Personality::Aggressive);
        assert_eq!(b.game.sans(), vec!["e4", "c5"]);
        assert!(!b.stats_recorded);
        // A resignation stored only in the headers is kept.
        let mut c = app();
        c.load_pgn_text("[White \"You\"]\n[Black \"Claude\"]\n[Result \"0-1\"]\n\n1. e4 e5 0-1")
            .unwrap();
        assert_eq!(c.game.result.as_ref().unwrap().winner, Some(Color::Black));
        assert!(c.stats_recorded, "loaded finished games are not counted");
        assert!(c.load_pgn_text("hello there").is_err());
    }

    fn play_all(a: &mut ChessApp, moves: &[&str]) {
        for u in moves {
            play_uci(a, u);
        }
    }

    #[test]
    fn every_game_is_kept_in_the_history() {
        let mut a = app();
        a.save_history();
        assert!(a.history.entries().is_empty(), "nothing to save before the first move");
        play_all(&mut a, &["e2e4", "c7c5"]);
        a.game.moves[1].comment = Some("Sharp!".into());
        a.game.moves[1].eval = Some(Eval::Pawns(0.4));
        play_uci(&mut a, "g1f3");
        let first = a.started;
        a.new_game();
        play_all(&mut a, &["d2d4", "d7d5"]);
        a.resign();
        let second = a.started;
        assert_ne!(first, second);
        // Going back to the unfinished game saves the one on the board first.
        a.open_saved(first);
        assert_eq!(a.history.entries().len(), 2);
        assert_eq!(a.history.get(second).unwrap().outcome, Outcome::Lost);
        assert_eq!(a.game.sans(), vec!["e4", "c5", "Nf3"]);
        assert!(a.claude_to_move());
        assert_eq!(a.shown_eval(), Some((Eval::Pawns(0.4), 2)));
        a.go_to(1);
        assert_eq!((a.shown_comment(), a.shown_eval()), ("", None));
        a.go_to(2);
        assert_eq!(a.shown_comment(), "Sharp!");
        // Carrying on adds to the same game.
        play_uci(&mut a, "d7d6");
        a.save_history();
        assert_eq!(a.history.entries().len(), 2);
        assert_eq!(a.history.get(first).unwrap().plies, 4);
        assert!(
            a.history
                .get(first)
                .unwrap()
                .opening
                .as_ref()
                .unwrap()
                .starts_with("Sicilian")
        );
    }

    #[test]
    fn undo_on_a_replayed_game_keeps_the_saved_one() {
        let mut a = app();
        play_all(&mut a, &["e2e4", "e7e5", "g1f3", "b8c6"]);
        a.resign();
        let id = a.started;
        a.open_saved(id);
        assert_eq!(a.view, Some(0));
        let text = a.history.get(id).unwrap().text.clone();
        a.undo();
        a.save_history();
        assert_eq!(a.history.entries().len(), 1);
        play_uci(&mut a, "f1c4");
        a.save_history();
        assert_eq!(a.history.entries().len(), 2);
        assert_eq!(a.history.get(id).unwrap().text, text);
        assert_eq!(a.settings.stats[&a.level].losses, 1);
    }

    #[test]
    fn pasted_and_deleted_games_wait_for_a_move() {
        let mut a = app();
        a.load_pgn_text("1. e4 e5 *").unwrap();
        a.save_history();
        assert!(a.history.entries().is_empty());
        play_uci(&mut a, "g1f3");
        a.save_history();
        assert_eq!(a.history.entries().len(), 1);
        a.delete_saved(a.started);
        a.save_history();
        assert!(a.history.entries().is_empty());
        play_uci(&mut a, "b8c6");
        play_uci(&mut a, "f1b5");
        a.save_history();
        assert_eq!(a.history.entries().len(), 1);
    }

    #[test]
    fn last_game_is_resumed_or_filed() {
        // From this version: same id, no copy.
        let mut a = app();
        play_all(&mut a, &["e2e4", "e7e5"]);
        a.started = 777;
        let text = a.saved_text();
        let mut b = app();
        b.restore_last_game(&text, 5);
        assert_eq!((b.started, b.game.moves.len()), (777, 2));
        assert_eq!(b.history.entries()[0].id, 777);
        // From an older version, already finished: goes into the history, and a new game starts.
        a.resign();
        let mut c = app();
        c.restore_last_game(&a.pgn_text(), 5);
        assert!(c.game.moves.is_empty());
        assert_eq!(c.history.get(5).unwrap().outcome, Outcome::Lost);
        assert!(c.settings.stats.is_empty(), "it was counted when it was played");
    }

    #[test]
    fn playing_from_an_earlier_position_starts_its_own_game() {
        let mut a = app();
        play_all(&mut a, &["e2e4", "e7e5", "g1f3", "b8c6", "f1c4", "f8c5"]);
        a.resign();
        assert!(a.can_play_from_here(), "a resigned position can still be played");
        let (id, losses) = (a.started, a.settings.stats[&a.level].losses);
        a.reviews.insert(id, Review::default());
        a.go_to(4);
        a.play_from(a.view_index());
        assert_eq!(a.game.sans(), vec!["e4", "e5", "Nf3", "Nc6"]);
        assert!(a.game.result.is_none() && a.is_live() && !a.can_play_from_here());
        a.save_history();
        assert_eq!(a.history.entries().len(), 1, "not saved until you move");
        play_uci(&mut a, "f1b5");
        a.resign();
        a.save_history();
        assert_eq!(a.history.entries().len(), 2);
        assert_eq!(a.history.entries()[0].from_ply, Some(4));
        assert_eq!(a.history.get(id).unwrap().plies, 6);
        assert_eq!(a.settings.stats[&a.level].losses, losses, "a second try isn't counted");
        // Going back shows the original and its review; from Claude's turn, Claude moves.
        a.open_saved(id);
        assert!(a.review.is_some());
        a.play_from(3);
        assert!(a.claude_to_move());
        play_uci(&mut a, "b8c6");
        a.save_history();
        assert_eq!(a.history.entries().len(), 2, "Claude's move alone doesn't save it");
        // The original again, from the very start.
        a.open_saved(id);
        a.play_from(0);
        assert!(a.game.moves.is_empty() && a.from_ply.is_none());
    }

    #[test]
    fn memory_follows_the_setting() {
        let mut a = app();
        play_all(&mut a, &["e2e4", "e7e5", "g1f3", "b8c6"]);
        a.new_game();
        assert!(a.memory(false).contains("1. e4 e5 2. Nf3 Nc6"));
        a.settings.remember_games = false;
        assert_eq!(a.memory(true), "");
    }

    #[test]
    fn opening_is_named() {
        let mut a = app();
        for u in ["e2e4", "c7c5", "g1f3"] {
            play_uci(&mut a, u);
        }
        a.update_opening();
        assert!(a.opening.as_ref().unwrap().name.starts_with("Sicilian Defense"));
    }

    #[test]
    fn editor_checks_positions() {
        let ok = editor_position(&Board::default(), Color::White).unwrap();
        assert_eq!(ok, Chess::default());
        assert!(editor_position(&Board::empty(), Color::White).is_err());
        // King and rook moved: castling rights are dropped instead of failing.
        let fen: Fen = "4k3/8/8/8/8/8/8/R5K1 w - - 0 1".parse().unwrap();
        let p = editor_position(&fen.as_setup().board, Color::White).unwrap();
        assert!(p.castles().castling_rights().is_empty());
        // Already mate.
        let fen: Fen = "7k/6Q1/6K1/8/8/8/8/8 b - - 0 1".parse().unwrap();
        assert!(editor_position(&fen.as_setup().board, Color::Black).is_err());
        // Bare kings.
        let fen: Fen = "4k3/8/8/8/8/8/8/4K3 w - - 0 1".parse().unwrap();
        assert!(editor_position(&fen.as_setup().board, Color::White).is_err());

        let mut ed = Editor::from_position(&Chess::default(), Color::White);
        ed.brush = Some(Piece {
            color: Color::White,
            role: Role::King,
        });
        ed.click(Square::D4);
        assert_eq!(ed.board.king_of(Color::White), Some(Square::D4));
        assert_eq!(ed.board.piece_at(Square::E1), None);
        ed.click(Square::D4);
        assert_eq!(ed.board.piece_at(Square::D4), None);
    }

    #[test]
    fn game_from_editor_with_claude_to_move() {
        let mut a = app();
        let pos = pos_from("4k3/8/8/8/8/8/4P3/4K3 b - - 0 1");
        a.start_game(pos, Color::White);
        assert!(a.claude_to_move());
        assert!(a.game.result.is_none());
        assert_eq!(a.game.start_ply(), 1);
        assert!(!a.game.starts_from_standard());
    }

    #[test]
    fn captured_pieces_and_balance() {
        let mut a = app();
        for u in ["e2e4", "d7d5", "e4d5", "d8d5", "b1c3", "d5a2", "a1a2"] {
            play_uci(&mut a, u);
        }
        let c = a.game.captured();
        assert_eq!(c.white_lost, vec![Role::Pawn, Role::Pawn]);
        assert_eq!(c.black_lost, vec![Role::Queen, Role::Pawn]);
        assert_eq!(c.balance, 8);
    }

    #[test]
    fn evaluation_bar_shares() {
        assert!((Eval::Pawns(0.0).white_share() - 0.5).abs() < 1e-6);
        assert!(Eval::Pawns(1.0).white_share() > 0.55);
        assert!(Eval::Pawns(-3.0).white_share() < 0.3);
        assert_eq!(Eval::Mate(2).white_share(), 1.0);
        assert_eq!(Eval::Mate(-1).white_share(), 0.0);
        assert_eq!(Eval::Pawns(0.84).label(), "+0.8");
        assert_eq!(Eval::Mate(-3).label(), "-M3");
    }

    #[test]
    fn dates() {
        assert_eq!(date_parts(0), (1970, 1, 1, 0, 0));
        assert_eq!(date_parts(1_765_808_100), (2025, 12, 15, 14, 15));
        assert_eq!(date_parts(951_782_400), (2000, 2, 29, 0, 0));
    }
}
