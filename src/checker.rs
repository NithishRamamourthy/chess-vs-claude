//! Move checker: a small chess search that looks a few moves ahead, so Claude can't simply leave a
//! piece hanging. It lists the sound moves; Claude still chooses between them.

use std::cmp::Reverse;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use shakmaty::san::SanPlus;
use shakmaty::{Chess, Color, Move, Position, Role, attacks};

use crate::game::uci;

const MATE: i32 = 30_000;

/// How far to look and how much worse than the best move a move may be.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Check {
    pub depth: i32,
    /// In hundredths of a pawn.
    pub window: i32,
    pub time: Duration,
}

/// A move that passed, with its score for the side to move and what is likely to follow.
#[derive(Clone, Debug)]
pub struct Sound {
    pub mv: Move,
    pub score: i32,
    pub line: Vec<Move>,
}

fn value(r: Role) -> i32 {
    match r {
        Role::Pawn => 100,
        Role::Knight => 320,
        Role::Bishop => 330,
        Role::Rook => 500,
        Role::Queen => 950,
        Role::King => 0,
    }
}

/// Score in hundredths of a pawn for the side to move.
fn evaluate(pos: &Chess) -> i32 {
    let board = pos.board();
    let big: i32 = board
        .clone()
        .into_iter()
        .filter(|(_, p)| p.role != Role::Pawn)
        .map(|(_, p)| value(p.role))
        .sum();
    let mid = (big as f32 / 5000.0).min(1.0);
    let mut pawns = [[0i32; 10]; 2]; // [White, Black], files shifted by one
    for sq in board.pawns() {
        let side = usize::from(board.black().contains(sq));
        pawns[side][usize::from(sq.file()) + 1] += 1;
    }
    let occupied = board.occupied();
    let mut total = 0.0;
    for (sq, p) in board.clone() {
        let white = p.color == Color::White;
        let f = usize::from(sq.file());
        let r = if white {
            usize::from(sq.rank())
        } else {
            7 - usize::from(sq.rank())
        };
        let (ff, rf) = (f as f32, r as f32);
        let centre = 7.0 - (2.0 * ff - 7.0).abs() / 2.0 - (2.0 * rf - 7.0).abs() / 2.0;
        let (own, opp) = (&pawns[usize::from(!white)], &pawns[usize::from(white)]);
        let when = |c: bool, v: f32| if c { v } else { 0.0 };
        let v = match p.role {
            Role::Pawn => {
                let passed = opp[f] + opp[f + 1] + opp[f + 2] == 0;
                rf * if f > 1 && f < 6 { 5.0 } else { 2.0 } + when(passed, rf * rf * 3.0)
                    - when(own[f + 1] > 1, 10.0)
                    - when(own[f] + own[f + 2] == 0, 12.0)
                    - when((f == 3 || f == 4) && r == 1, 12.0)
            }
            Role::Knight => centre * 8.0 - 28.0 - when(r == 0, 8.0),
            Role::Bishop => {
                centre * 4.0 - 12.0 - when(r == 0, 10.0) + 3.0 * attacks::bishop_attacks(sq, occupied).count() as f32
            }
            Role::Rook => {
                when(own[f + 1] == 0, if opp[f + 1] > 0 { 12.0 } else { 22.0 })
                    + when(r == 6, 18.0)
                    + 2.0 * attacks::rook_attacks(sq, occupied).count() as f32
            }
            Role::Queen => centre * 2.0 * (1.0 - mid) - when(mid > 0.8 && r > 2, 8.0),
            Role::King => {
                let mut guards = attacks::pawn_attacks(p.color, sq);
                if let Some(front) = sq.offset(if white { 8 } else { -8 }) {
                    guards.add(front);
                }
                let shield = when(
                    r < 2,
                    12.0 * (guards & board.pawns() & board.by_color(p.color)).count() as f32,
                );
                let home = when(r == 0 && !(3..=5).contains(&f), 22.0);
                mid * (shield - rf * 18.0 + home - when(own[f + 1] == 0, 18.0)) + (1.0 - mid) * centre * 8.0
            }
        } + value(p.role) as f32;
        total += if white { v } else { -v };
    }
    for (color, sign) in [(Color::White, 30.0), (Color::Black, -30.0)] {
        if (board.bishops() & board.by_color(color)).count() > 1 {
            total += sign;
        }
    }
    let total = total.round() as i32;
    8 + if pos.turn() == Color::White { total } else { -total }
}

struct Search<'a> {
    nodes: u32,
    deadline: Option<Instant>,
    cancel: &'a AtomicBool,
    stopped: bool,
    killers: Vec<Option<Move>>,
    history: Vec<i32>,
}

fn gain(m: &Move) -> i32 {
    m.capture().map_or(0, |c| value(c) * 10 - value(m.role()) / 10) + m.promotion().map_or(0, value)
}

fn slot(turn: Color, m: &Move) -> usize {
    let from = m.from().map_or(0, usize::from);
    usize::from(turn == Color::Black) * 4096 + from * 64 + usize::from(m.to())
}

fn after(pos: &Chess, m: Move) -> Chess {
    let mut next = pos.clone();
    next.play_unchecked(m);
    next
}

impl Search<'_> {
    fn tick(&mut self) -> bool {
        self.nodes += 1;
        if self.nodes % 1024 == 0
            && (self.cancel.load(Ordering::Relaxed) || self.deadline.is_some_and(|d| Instant::now() > d))
        {
            self.stopped = true;
        }
        self.stopped
    }

    /// Follow captures until the position is quiet.
    fn quiet(&mut self, pos: &Chess, mut alpha: i32, beta: i32, ply: i32, depth: i32) -> i32 {
        if self.tick() {
            return 0;
        }
        let check = depth < 4 && pos.is_check();
        let mut best = -MATE + ply;
        if !check {
            best = evaluate(pos);
            if best >= beta {
                return best;
            }
            alpha = alpha.max(best);
        }
        let mut moves = pos.legal_moves();
        if !check {
            moves.retain(|m| m.is_capture() || m.promotion() == Some(Role::Queen));
        }
        moves.sort_by_key(|m| Reverse(gain(m)));
        for m in moves {
            let most = m.capture().map_or(0, value) + if m.is_promotion() { 900 } else { 0 };
            if !check && best + most + 200 < alpha {
                continue;
            }
            let s = -self.quiet(&after(pos, m), -beta, -alpha, ply + 1, depth + 1);
            if self.stopped {
                return 0;
            }
            if s > best {
                best = s;
                alpha = alpha.max(s);
                if s >= beta {
                    break;
                }
            }
        }
        best
    }

    fn search(&mut self, pos: &Chess, mut depth: i32, mut alpha: i32, beta: i32, ply: i32, pv: &mut Vec<Move>) -> i32 {
        pv.clear();
        let check = pos.is_check();
        if check && ply < 12 {
            depth += 1;
        }
        if depth <= 0 {
            return self.quiet(pos, alpha, beta, ply, 0);
        }
        if self.tick() {
            return 0;
        }
        let mut moves = pos.legal_moves();
        if moves.is_empty() {
            return if check { -MATE + ply } else { 0 };
        }
        let killer = self.killers[ply as usize];
        moves.sort_by_cached_key(|m| {
            Reverse(match gain(m) {
                0 if killer == Some(*m) => 900_000,
                0 => self.history[slot(pos.turn(), m)].min(800_000),
                g => 1_000_000 + g,
            })
        });
        let mut best = -MATE;
        let mut line = Vec::new();
        for (i, m) in moves.into_iter().enumerate() {
            let next = after(pos, m);
            let mut s = 0;
            if i > 0 {
                s = -self.search(&next, depth - 1, -alpha - 1, -alpha, ply + 1, &mut line);
            }
            if i == 0 || (s > alpha && s < beta) {
                s = -self.search(&next, depth - 1, -beta, -alpha, ply + 1, &mut line);
            }
            if self.stopped {
                return 0;
            }
            if s > best {
                best = s;
                if s > alpha {
                    alpha = s;
                    pv.clear();
                    pv.push(m);
                    pv.append(&mut line);
                }
                if s >= beta {
                    if gain(&m) == 0 {
                        self.killers[ply as usize] = Some(m);
                        self.history[slot(pos.turn(), &m)] += depth * depth;
                    }
                    break;
                }
            }
        }
        best
    }
}

/// The sound moves in a position, best first. Never empty unless there are no legal moves.
pub fn check(pos: &Chess, limits: Check, cancel: &AtomicBool) -> Vec<Sound> {
    let end = Instant::now() + limits.time;
    let mut s = Search {
        nodes: 0,
        deadline: None,
        cancel,
        stopped: false,
        killers: vec![None; 64],
        history: vec![0; 8192],
    };
    let mut root: Vec<(Sound, bool)> = pos
        .legal_moves()
        .into_iter()
        .map(|mv| {
            let line = Vec::new();
            (Sound { mv, score: 0, line }, true)
        })
        .collect();
    for depth in 1..=limits.depth {
        if depth > 2 {
            s.deadline = Some(end); // the first two passes always finish
        }
        let mut best = -MATE;
        let mut done = Vec::with_capacity(root.len());
        for (r, _) in &root {
            let floor = (best - limits.window - 1).max(-MATE);
            let mut line = Vec::new();
            let score = -s.search(&after(pos, r.mv), depth - 1, -MATE, -floor, 1, &mut line);
            if s.stopped {
                break;
            }
            best = best.max(score);
            line.truncate(5);
            done.push((Sound { mv: r.mv, score, line }, score > floor || floor == -MATE));
        }
        if s.stopped {
            break;
        }
        done.sort_by_key(|(r, _)| Reverse(r.score));
        root = done;
        if Instant::now() > end {
            break;
        }
    }
    let best = root.first().map_or(0, |(r, _)| r.score);
    root.into_iter()
        .filter(|(r, seen)| *seen && r.score >= best - limits.window)
        .map(|(r, _)| r)
        .collect()
}

/// The checked moves as Claude reads them.
pub fn describe(pos: &Chess, moves: &[Sound]) -> String {
    let mut out = String::new();
    for m in moves {
        let mut p = pos.clone();
        let mut sans = Vec::new();
        for mv in std::iter::once(&m.mv).chain(&m.line) {
            sans.push(SanPlus::from_move_and_play_unchecked(&mut p, *mv).to_string());
        }
        let score = match m.score {
            s if s > MATE - 1000 => "forces checkmate".to_string(),
            s if s < 1000 - MATE => "gets checkmated".to_string(),
            s => format!("{:+.1}", s as f32 / 100.0),
        };
        out.push_str(&format!("- {} ({}): {score}", uci(&m.mv), sans[0]));
        if sans.len() > 1 {
            out.push_str(&format!(", likely next: {}", sans[1..].join(" ")));
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::level;
    use shakmaty::CastlingMode;
    use shakmaty::fen::Fen;

    fn sound(fen: &str, level: u8) -> Vec<String> {
        let fen: Fen = fen.parse().unwrap();
        let pos: Chess = fen.into_position(CastlingMode::Standard).unwrap();
        let mut limits = level::plan(level).check.unwrap();
        limits.time = Duration::from_secs(20);
        let moves = check(&pos, limits, &AtomicBool::new(false));
        describe(&pos, &moves).lines().map(str::to_string).collect()
    }

    fn has(list: &[String], uci: &str) -> bool {
        list.iter().any(|l| l.starts_with(&format!("- {uci} ")))
    }

    /// Both mistakes come from a real level 60 game.
    #[test]
    fn real_blunders_are_ruled_out() {
        // ...Nc6 walks into the fork d5.
        let l = sound("r2qkb1r/pp3pp1/3pbp1p/8/1n1PP3/2N2N2/2P2PPP/R2QKB1R b KQkq - 0 10", 60);
        assert!(has(&l, "a7a6") && !has(&l, "b4c6"), "{l:#?}");
        // ...Qb6 leaves the queen to be taken.
        let l = sound("r2q1rk1/1p2bpp1/p2p1p1p/8/3NP3/5N2/2P2PPP/RQ3RK1 b - - 3 17", 60);
        assert!(!l.is_empty() && !has(&l, "d8b6"), "{l:#?}");
        // Even the lowest checked level sees that.
        assert!(!has(
            &sound("r2q1rk1/1p2bpp1/p2p1p1p/8/3NP3/5N2/2P2PPP/RQ3RK1 b - - 3 17", 30),
            "d8b6"
        ));
    }

    #[test]
    fn mates_are_found_and_described() {
        let l = sound("6k1/5ppp/8/8/8/8/5PPP/3R2K1 w - - 0 1", 30);
        assert_eq!(l, vec!["- d1d8 (Rd8#): forces checkmate"]);
        // A forced move is always allowed, however bad.
        assert_eq!(sound("k7/8/1K6/8/8/8/8/7R b - - 0 1", 100).len(), 1);
    }

    #[test]
    fn stops_when_cancelled() {
        let limits = Check {
            depth: 30,
            window: 50,
            time: Duration::from_secs(60),
        };
        let started = Instant::now();
        let moves = check(&Chess::default(), limits, &AtomicBool::new(true));
        assert!(!moves.is_empty());
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
