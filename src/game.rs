//! Game state and rules helpers that don't depend on the UI.

use shakmaty::fen::Fen;
use shakmaty::san::SanPlus;
use shakmaty::uci::UciMove;
use shakmaty::{CastlingMode, Chess, Color, EnPassantMode, Move, Position, Role, Square};

/// Claude's read of a position, always from White's point of view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Eval {
    /// Advantage in pawns (+ = White is better).
    Pawns(f32),
    /// Forced mate in N moves (+ = White mates, - = Black mates).
    Mate(i32),
}

impl Eval {
    /// A number for the evaluation bar: -10..=10, mates at the ends.
    pub fn bar_value(self) -> f32 {
        match self {
            Eval::Pawns(p) => p.clamp(-10.0, 10.0),
            Eval::Mate(n) if n >= 0 => 10.0,
            Eval::Mate(_) => -10.0,
        }
    }

    /// Share of the bar that belongs to White, 0..=1.
    pub fn white_share(self) -> f32 {
        let v = self.bar_value();
        // Smooth curve: +1 pawn ≈ 60%, +3 ≈ 77%, +10 = 100%.
        if v.abs() >= 10.0 {
            return if v > 0.0 { 1.0 } else { 0.0 };
        }
        0.5 + 0.5 * (v / 3.0).tanh()
    }

    pub fn label(self) -> String {
        match self {
            Eval::Pawns(p) if p.abs() < 0.05 => "0.0".into(),
            Eval::Pawns(p) => format!("{p:+.1}"),
            Eval::Mate(n) if n >= 0 => format!("M{n}"),
            Eval::Mate(n) => format!("-M{}", -n),
        }
    }
}

/// One move that was played.
#[derive(Clone, Debug)]
pub struct Played {
    #[allow(dead_code)]
    pub mv: Move,
    pub san: String,
    pub from: Option<Square>,
    pub to: Square,
    /// What Claude said with this move (only for Claude's moves).
    pub comment: Option<String>,
    /// Claude's evaluation after this move.
    pub eval: Option<Eval>,
}

/// How a finished game ended.
#[derive(Clone, Debug, PartialEq)]
pub struct GameEnd {
    pub text: String,
    /// `Some(color)` = that side won, `None` = draw.
    pub winner: Option<Color>,
}

impl GameEnd {
    pub fn new(text: impl Into<String>, winner: Option<Color>) -> Self {
        Self {
            text: text.into(),
            winner,
        }
    }

    /// PGN result tag: "1-0", "0-1" or "1/2-1/2".
    pub fn pgn(&self) -> &'static str {
        match self.winner {
            Some(Color::White) => "1-0",
            Some(Color::Black) => "0-1",
            None => "1/2-1/2",
        }
    }
}

#[derive(Clone)]
pub struct Game {
    /// Every position so far, starting with the initial one (for undo, replay and repetition).
    pub positions: Vec<Chess>,
    pub moves: Vec<Played>,
    pub result: Option<GameEnd>,
}

impl Default for Game {
    fn default() -> Self {
        Self::from_position(Chess::default())
    }
}

impl Game {
    pub fn from_position(start: Chess) -> Self {
        let result = game_result(&start, std::slice::from_ref(&start));
        Self {
            positions: vec![start],
            moves: Vec::new(),
            result,
        }
    }

    pub fn pos(&self) -> &Chess {
        self.positions.last().expect("at least one position")
    }

    pub fn start(&self) -> &Chess {
        &self.positions[0]
    }

    pub fn starts_from_standard(&self) -> bool {
        repetition_key(self.start()) == repetition_key(&Chess::default())
    }

    /// Play a legal move and update the result.
    pub fn play(&mut self, m: Move, comment: Option<String>) -> &Played {
        let pos = self.pos().clone();
        let san = SanPlus::from_move(pos.clone(), m).to_string();
        let (from, to) = uci_squares(&m);
        let mut next = pos;
        next.play_unchecked(m);
        self.positions.push(next);
        self.moves.push(Played {
            mv: m,
            san,
            from,
            to,
            comment,
            eval: None,
        });
        self.result = game_result(self.pos(), &self.positions);
        self.moves.last().unwrap()
    }

    /// Take back one move.
    pub fn pop(&mut self) -> Option<Played> {
        let p = self.moves.pop()?;
        self.positions.pop();
        self.result = game_result(self.pos(), &self.positions);
        Some(p)
    }

    /// The move number and side of the first move of the game, for PGN and notation.
    pub fn start_ply(&self) -> usize {
        let s = self.start();
        (s.fullmoves().get() as usize - 1) * 2 + usize::from(s.turn() == Color::Black)
    }

    /// SAN moves so far.
    pub fn sans(&self) -> Vec<String> {
        self.moves.iter().map(|p| p.san.clone()).collect()
    }

    /// Move text like "1. e4 e5 2. Nf3", numbered from the start position.
    pub fn movetext(&self) -> String {
        movetext_from(self.start_ply(), &self.sans())
    }

    /// Pieces each side has lost compared with the start of the game, and the material balance
    /// (White minus Black, in pawns).
    pub fn captured(&self) -> Captured {
        captured(self.start(), self.pos())
    }
}

/// Pieces taken from each side, in display order (queen first).
#[derive(Debug, Default, PartialEq)]
pub struct Captured {
    /// Pieces White has lost (i.e. Black has taken).
    pub white_lost: Vec<Role>,
    /// Pieces Black has lost.
    pub black_lost: Vec<Role>,
    /// White's material minus Black's, in pawns.
    pub balance: i32,
}

pub fn role_value(r: Role) -> i32 {
    match r {
        Role::Pawn => 1,
        Role::Knight | Role::Bishop => 3,
        Role::Rook => 5,
        Role::Queen => 9,
        Role::King => 0,
    }
}

pub fn captured(start: &Chess, now: &Chess) -> Captured {
    let order = [Role::Queen, Role::Rook, Role::Bishop, Role::Knight, Role::Pawn];
    let mut c = Captured::default();
    for color in [Color::White, Color::Black] {
        let before = start.board().material_side(color);
        let after = now.board().material_side(color);
        let lost = if color == Color::White {
            &mut c.white_lost
        } else {
            &mut c.black_lost
        };
        for r in order {
            let n = before.get(r).saturating_sub(*after.get(r));
            for _ in 0..n {
                lost.push(r);
            }
        }
    }
    let total = |color| {
        let m = now.board().material_side(color);
        order.iter().map(|r| *m.get(*r) as i32 * role_value(*r)).sum::<i32>()
    };
    c.balance = total(Color::White) - total(Color::Black);
    c
}

/// Squares a move can be completed on by clicking: the UCI target, and for castling
/// also the rook's square.
pub fn targets(m: &Move) -> Vec<Square> {
    let (_, uci_to) = uci_squares(m);
    let mut v = vec![uci_to];
    if m.is_castle() {
        v.push(m.to());
    }
    v
}

pub fn uci_squares(m: &Move) -> (Option<Square>, Square) {
    match m.to_uci(CastlingMode::Standard) {
        UciMove::Normal { from, to, .. } => (Some(from), to),
        UciMove::Put { to, .. } => (None, to),
        UciMove::Null => (m.from(), m.to()),
    }
}

pub fn uci(m: &Move) -> String {
    m.to_uci(CastlingMode::Standard).to_string()
}

pub fn fen(pos: &Chess) -> String {
    Fen::from_position(pos, EnPassantMode::Legal).to_string()
}

/// Board + side to move + castling + en passant: the parts that matter for repetition.
pub fn repetition_key(pos: &Chess) -> String {
    let fen = fen(pos);
    fen.split(' ').take(4).collect::<Vec<_>>().join(" ")
}

pub fn color_name(c: Color) -> &'static str {
    if c == Color::White { "White" } else { "Black" }
}

pub fn game_result(pos: &Chess, positions: &[Chess]) -> Option<GameEnd> {
    if pos.is_checkmate() {
        let winner = !pos.turn();
        return Some(GameEnd::new(
            format!("Checkmate — {} wins", color_name(winner)),
            Some(winner),
        ));
    }
    if pos.is_stalemate() {
        return Some(GameEnd::new("Draw by stalemate", None));
    }
    if pos.is_insufficient_material() {
        return Some(GameEnd::new("Draw — insufficient material", None));
    }
    if pos.halfmoves() >= 100 {
        return Some(GameEnd::new("Draw by the 50-move rule", None));
    }
    let key = repetition_key(pos);
    if positions.iter().filter(|p| repetition_key(p) == key).count() >= 3 {
        return Some(GameEnd::new("Draw by threefold repetition", None));
    }
    None
}

/// Move text numbered from `start_ply` (0 = White's first move of move 1).
pub fn movetext_from(start_ply: usize, history: &[String]) -> String {
    if history.is_empty() {
        return "(none — this is the first move)".into();
    }
    let mut out = String::new();
    for (i, san) in history.iter().enumerate() {
        let ply = start_ply + i;
        let num = ply / 2 + 1;
        if ply % 2 == 0 {
            out.push_str(&format!("{num}. {san} "));
        } else if i == 0 {
            out.push_str(&format!("{num}... {san} "));
        } else {
            out.push_str(&format!("{san} "));
        }
    }
    out.trim_end().to_string()
}

/// The way a move number is written in notation for the given ply: "12." or "12...".
pub fn move_label(ply: usize) -> String {
    let num = ply / 2 + 1;
    if ply % 2 == 0 {
        format!("{num}.")
    } else {
        format!("{num}...")
    }
}
