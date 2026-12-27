//! Everything we ask Claude: its moves, hints, chat answers and the game review.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use shakmaty::fen::Fen;
use shakmaty::san::{San, SanPlus};
use shakmaty::uci::UciMove;
use shakmaty::{Chess, Color, EnPassantMode, File, Move, Position, Rank, Square};

use crate::checker::{self, Sound};
use crate::claude::{self, Request};
use crate::game::{Eval, color_name, uci};
use crate::level::{self, LevelPlan, Personality};

/// How hard Claude thinks. Current models ignore the older `MAX_THINKING_TOKENS`.
pub const EFFORT_ENV: &str = "CLAUDE_CODE_EFFORT_LEVEL";

/// The model to ask for by its exact name.
fn exact_model(name: &str) -> &str {
    match name {
        "sonnet" => level::SONNET,
        "opus" => level::OPUS,
        other => other,
    }
}

/// Call the CLI. If it fails with an exact model name (an older CLI, or a plan without that model),
/// try once more with the plain name, which means the newest version that CLI knows.
pub fn ask(path: &Path, prompt: &str, req: &Request, cancel: &AtomicBool) -> Result<String, String> {
    let plain = match req.model.as_str() {
        level::SONNET => "sonnet",
        level::OPUS => "opus",
        _ => return claude::ask(path, prompt, req, cancel),
    };
    match claude::ask(path, prompt, req, cancel) {
        Err(e) if e.starts_with(claude::EXITED) => {
            let model = plain.to_string();
            claude::ask(path, prompt, &Request { model, ..req.clone() }, cancel)
        }
        r => r,
    }
}

/// Build the CLI request for a level: model, thinking effort and timeout.
/// `model_setting` is "auto" (by level), "" (CLI default) or a model name.
pub fn request_for(plan: &LevelPlan, model_setting: &str) -> Request {
    let model = if model_setting == "auto" {
        plan.model.to_string()
    } else {
        model_setting.to_string()
    };
    Request {
        model: exact_model(&model).to_string(),
        envs: vec![(EFFORT_ENV.into(), plan.effort.to_string())],
        timeout: Duration::from_secs(plan.timeout_secs),
    }
}

/// Request used for hints, chat, evaluation and the game review.
pub fn coach_request(model_setting: &str) -> Request {
    let model = if model_setting == "auto" {
        "sonnet".to_string()
    } else {
        model_setting.to_string()
    };
    Request {
        model: exact_model(&model).to_string(),
        envs: vec![(EFFORT_ENV.into(), "medium".into())],
        timeout: Duration::from_secs(360),
    }
}

// ---------------------------------------------------------------------------
// Prompts
// ---------------------------------------------------------------------------

pub fn ascii_board(pos: &Chess) -> String {
    let mut s = String::new();
    for r in (0..8).rev() {
        s.push_str(&format!("{} ", r + 1));
        for f in 0..8 {
            let sq = Square::from_coords(File::new(f), Rank::new(r));
            let c = pos.board().piece_at(sq).map(|p| p.char()).unwrap_or('.');
            s.push(c);
            s.push(' ');
        }
        s.push('\n');
    }
    s.push_str("  a b c d e f g h\n");
    s
}

fn position_block(pos: &Chess, movetext: &str, opening: Option<&str>) -> String {
    let mut s = format!(
        "Moves so far: {movetext}\n\n\
         Current position (FEN): {}\n\n\
         Board (uppercase = White, lowercase = Black, rank 8 at the top):\n{}",
        Fen::from_position(pos, EnPassantMode::Legal),
        ascii_board(pos),
    );
    if let Some(o) = opening {
        s.push_str(&format!("Opening: {o}\n"));
    }
    s
}

const EVAL_LINE: &str = "EVAL: <your evaluation of the position after your move, from White's \
point of view, in pawns, like +0.8 or -1.5; or M3 / -M3 if a side has a forced mate>";

/// Everything that shapes one of Claude's moves.
pub struct MoveSpec<'a> {
    pub pos: &'a Chess,
    pub movetext: &'a str,
    pub plan: &'a LevelPlan,
    pub personality: Personality,
    /// The moves Claude may choose from.
    pub allowed: &'a [Move],
    /// The same moves with their scores, when the move checker has looked at them.
    pub checked: &'a [Sound],
    /// What Claude is told about earlier games (may be empty).
    pub memory: &'a str,
}

pub fn build_prompt(spec: &MoveSpec, feedback: Option<&str>) -> String {
    let pos = spec.pos;
    let side = color_name(pos.turn());
    let legal_san: Vec<String> = spec
        .allowed
        .iter()
        .map(|m| San::from_move(pos, *m).to_string())
        .collect();
    let legal_uci: Vec<String> = spec.allowed.iter().map(uci).collect();
    let restricted = spec.allowed.len() < pos.legal_moves().len();
    let list_name = if restricted {
        "The moves you may choose from this turn"
    } else {
        "Your legal moves"
    };
    let memory = if spec.memory.is_empty() {
        String::new()
    } else {
        format!(
            "{}Use them the way a regular opponent would: vary your openings, and steer toward \
             positions this human has found hard, while keeping to the strength above. Mention an \
             earlier game in your comment only when it truly fits.\n\n",
            spec.memory
        )
    };
    let moves = if spec.checked.is_empty() {
        format!(
            "{list_name} (SAN): {}\nSame moves in UCI: {}\n",
            legal_san.join(" "),
            legal_uci.join(" ")
        )
    } else {
        format!(
            "A move checker has looked a few turns ahead. These are the sound moves, best first, with \
             the score in pawns from your side (+ is good for you). Moves that lose material or get \
             mated were left out. Trust these scores over your own reading of the board.\n{}",
            checker::describe(pos, spec.checked)
        )
    };
    let truthful = if spec.checked.is_empty() {
        ""
    } else {
        "; it must fit what is really on the board and who is ahead"
    };
    let mut p = format!(
        "You are playing a game of chess against a human. You play {side}, and it is your move.\n\
         Do not use any tools; just answer.\n\n\
         {}\n\
         {moves}\n\
         Strength: aim to play at about {} Elo. {}\n\
         {}\n\n\
         {memory}\
         Then end your answer with exactly these three lines:\n\
         MOVE: <your move, copied from the list above>\n\
         {EVAL_LINE}\n\
         COMMENT: <{}{truthful}>\n",
        position_block(pos, spec.movetext, None),
        spec.plan.rating,
        spec.plan.analysis,
        spec.personality.style(),
        spec.personality.voice(),
    );
    if restricted {
        p.push_str("\nOnly the moves in the list above are allowed this turn.\n");
    }
    if let Some(f) = feedback {
        p.push_str(&format!("\nIMPORTANT: {f}\n"));
    }
    p
}

pub fn hint_prompt(pos: &Chess, movetext: &str, opening: Option<&str>, best: &[Sound]) -> String {
    let side = color_name(pos.turn());
    let choices = if best.is_empty() {
        let legal: Vec<String> = pos.legal_moves().iter().map(uci).collect();
        format!("Legal moves (UCI): {}\n", legal.join(" "))
    } else {
        format!(
            "A move checker looked several turns ahead. These are the best moves, best first, with the \
             score in pawns from your student's side. Trust them over your own reading of the board:\n{}",
            checker::describe(pos, best)
        )
    };
    format!(
        "You are a friendly chess coach. Your student plays {side} in a game against an AI \
         opponent, and it is your student's move. Do not use any tools; just answer.\n\n\
         {}\n\
         {choices}\n\
         Pick the best move for {side}. Then end your answer with exactly these lines:\n\
         MOVE: <the move, in UCI from the list above>\n\
         {EVAL_LINE}\n\
         WHY: <two or three short sentences, in plain words, on why this move is good and what \
         to watch out for>\n",
        position_block(pos, movetext, opening),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn chat_prompt(
    pos: &Chess,
    movetext: &str,
    opening: Option<&str>,
    claude_color: Color,
    personality: Personality,
    memory: &str,
    history: &[(String, String)],
    question: &str,
) -> String {
    let mut s = format!(
        "You are Claude, playing chess against a human in a desktop app. You play {}; the human \
         plays {}. Your personality in this game: {} The human is asking you a question about \
         the game during play. Do not use any tools. Answer in a few sentences of plain text \
         (no markdown headings), honestly and helpfully, staying in character.\n\n{}\n",
        color_name(claude_color),
        color_name(!claude_color),
        personality.voice(),
        position_block(pos, movetext, opening),
    );
    if !memory.is_empty() {
        s.push_str(memory);
        s.push('\n');
    }
    if !history.is_empty() {
        s.push_str("Earlier in this chat:\n");
        for (q, a) in history.iter().rev().take(6).rev() {
            s.push_str(&format!("Human: {q}\nYou: {a}\n"));
        }
        s.push('\n');
    }
    s.push_str(&format!("Human: {question}\nYou:"));
    s
}

pub fn review_prompt(pgn: &str, human: Color) -> String {
    format!(
        "You are a friendly chess coach reviewing a finished game. Your student played {} \
         against an AI. Do not use any tools; just answer.\n\n\
         The game in PGN:\n{pgn}\n\n\
         Pick out your student's best moves and biggest mistakes (up to 3 of each; fewer if the \
         game was short). Write each one on its own line, exactly in one of these formats, with \
         the move written like \"12. Nf3\" for a White move or \"12... Nf6\" for a Black move:\n\
         BEST: <move> | <why it was good, one sentence>\n\
         MISTAKE: <move> | <a better move> | <what went wrong, one sentence>\n\
         Then finish with one line:\n\
         SUMMARY: <two or three sentences on how the game went and one thing to practise>\n",
        color_name(human)
    )
}

// ---------------------------------------------------------------------------
// Parsing answers
// ---------------------------------------------------------------------------

fn clean_token(t: &str) -> &str {
    t.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '=' && c != '+' && c != '#')
}

pub fn token_to_move(pos: &Chess, token: &str) -> Option<Move> {
    let t = clean_token(token);
    if t.is_empty() {
        return None;
    }
    if let Ok(u) = t.to_ascii_lowercase().parse::<UciMove>() {
        if let Ok(m) = u.to_move(pos) {
            return Some(m);
        }
    }
    let t = t.replace('0', "O");
    if let Ok(s) = SanPlus::from_ascii(t.as_bytes()) {
        if let Ok(m) = s.san.to_move(pos) {
            return Some(m);
        }
    }
    None
}

/// Strip markdown decoration from the start of a line.
fn bare(line: &str) -> &str {
    line.trim().trim_start_matches(['*', '#', '-', ' ', '>', '`'])
}

/// If the line starts with `KEY:` (any case, markdown allowed), return the rest.
fn field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let l = bare(line);
    let n = key.len();
    if l.len() >= n + 1 && l.is_char_boundary(n) && l[..n].eq_ignore_ascii_case(key) && l[n..].starts_with(':') {
        Some(l[n + 1..].trim().trim_matches(['*', '`']).trim())
    } else {
        None
    }
}

pub fn parse_reply(pos: &Chess, reply: &str) -> (Option<Move>, String) {
    let mut comment = String::new();
    let mut mv = None;
    let mut saw_move_line = false;
    for line in reply.lines() {
        if let Some(rest) = field(line, "MOVE") {
            saw_move_line = true;
            if mv.is_none() {
                for tok in rest.split_whitespace() {
                    if let Some(m) = token_to_move(pos, tok) {
                        mv = Some(m);
                        break;
                    }
                }
            }
        } else if let Some(rest) = field(line, "COMMENT") {
            comment = rest.to_string();
        }
    }
    if mv.is_none() && !saw_move_line {
        // No MOVE: line at all: fall back to the last legal-looking move in the text
        // (ignoring the comment). An illegal MOVE: line is left as None so Claude is asked again.
        mv = reply
            .lines()
            .filter(|l| field(l, "COMMENT").is_none() && field(l, "EVAL").is_none())
            .flat_map(str::split_whitespace)
            .filter_map(|t| token_to_move(pos, t))
            .last();
    }
    (mv, comment)
}

/// Read an `EVAL:` line: "+0.8", "-1.5", "0.00", "M3", "-M2", "#3", "+M1".
pub fn parse_eval(reply: &str) -> Option<Eval> {
    let rest = reply.lines().rev().find_map(|l| field(l, "EVAL"))?;
    let tok = rest.split_whitespace().next()?.trim_end_matches([',', ';', '.']);
    let tok = tok.replace('−', "-");
    let (neg, body) = match tok.strip_prefix('-') {
        Some(b) => (true, b),
        None => (false, tok.strip_prefix('+').unwrap_or(&tok)),
    };
    let body = body.trim_start_matches('+');
    if let Some(n) = body.strip_prefix(['M', 'm', '#']) {
        let n: i32 = n.trim_start_matches('+').parse().ok()?;
        return Some(Eval::Mate(if neg { -n } else { n }));
    }
    let v: f32 = body.parse().ok()?;
    if !v.is_finite() {
        return None;
    }
    Some(Eval::Pawns(if neg { -v } else { v }))
}

/// The text after `WHY:` (may run over several lines).
pub fn parse_why(reply: &str) -> String {
    let mut out = Vec::new();
    let mut on = false;
    for line in reply.lines() {
        if let Some(rest) = field(line, "WHY") {
            on = true;
            out.clear();
            if !rest.is_empty() {
                out.push(rest.to_string());
            }
        } else if on {
            if field(line, "MOVE").is_some() || field(line, "EVAL").is_some() {
                on = false;
            } else if !line.trim().is_empty() {
                out.push(line.trim().to_string());
            }
        }
    }
    out.join(" ")
}

#[derive(Clone, Debug, PartialEq)]
pub enum ReviewKind {
    Best,
    Mistake,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ReviewItem {
    pub kind: ReviewKind,
    /// The move as Claude wrote it, e.g. "12. Nf3".
    pub label: String,
    /// Index into the game's move list, when the move could be matched.
    pub move_index: Option<usize>,
    pub better: Option<String>,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Review {
    pub items: Vec<ReviewItem>,
    pub summary: String,
    pub raw: String,
}

/// Find which move of the game a label like "12. Nf3" or "12...Nf6" means.
pub fn locate_move(label: &str, start_ply: usize, sans: &[String]) -> Option<usize> {
    let l = label.trim();
    let digits: String = l.chars().take_while(|c| c.is_ascii_digit()).collect();
    let num: usize = digits.parse().ok()?;
    let rest = &l[digits.len()..];
    let black = rest.starts_with("...") || rest.starts_with("..") || rest.starts_with('…');
    let san = rest
        .trim_start_matches(['.', '…', ' '])
        .split_whitespace()
        .next()
        .unwrap_or("");
    let ply = (num.checked_sub(1)?) * 2 + usize::from(black);
    let norm = |s: &str| s.trim_end_matches(['+', '#', '!', '?']).replace('0', "O");
    let by_number = ply.checked_sub(start_ply).filter(|&i| i < sans.len());
    if let Some(i) = by_number {
        if san.is_empty() || norm(&sans[i]) == norm(san) {
            return Some(i);
        }
    }
    // Number didn't line up: fall back to the first move with that SAN by the same side.
    if !san.is_empty() {
        return sans
            .iter()
            .enumerate()
            .find(|(i, s)| (start_ply + i) % 2 == ply % 2 && norm(s) == norm(san))
            .map(|(i, _)| i);
    }
    by_number
}

pub fn parse_review(reply: &str, start_ply: usize, sans: &[String]) -> Review {
    let mut r = Review {
        raw: reply.to_string(),
        ..Default::default()
    };
    for line in reply.lines() {
        if let Some(rest) = field(line, "BEST") {
            let parts: Vec<&str> = rest.splitn(2, '|').map(str::trim).collect();
            let label = parts[0].to_string();
            r.items.push(ReviewItem {
                kind: ReviewKind::Best,
                move_index: locate_move(&label, start_ply, sans),
                label,
                better: None,
                text: parts.get(1).unwrap_or(&"").to_string(),
            });
        } else if let Some(rest) = field(line, "MISTAKE") {
            let parts: Vec<&str> = rest.splitn(3, '|').map(str::trim).collect();
            let label = parts[0].to_string();
            r.items.push(ReviewItem {
                kind: ReviewKind::Mistake,
                move_index: locate_move(&label, start_ply, sans),
                label,
                better: parts.get(1).filter(|s| !s.is_empty()).map(|s| s.to_string()),
                text: parts.get(2).unwrap_or(&"").to_string(),
            });
        } else if let Some(rest) = field(line, "SUMMARY") {
            r.summary = rest.to_string();
        }
    }
    r
}

// ---------------------------------------------------------------------------
// Running the requests (on a background thread)
// ---------------------------------------------------------------------------

pub struct ClaudeMove {
    pub mv: Move,
    pub comment: String,
    pub eval: Option<Eval>,
    pub raw: String,
    pub note: Option<String>,
}

/// Ask Claude for a move, retrying with feedback when the answer is not an allowed move.
pub fn think(path: &Path, req: &Request, spec: &MoveSpec, cancel: &AtomicBool) -> Result<ClaudeMove, String> {
    let mut feedback: Option<String> = None;
    let mut raw = String::new();
    for _ in 0..3 {
        let prompt = build_prompt(spec, feedback.as_deref());
        raw = ask(path, &prompt, req, cancel)?;
        let (mv, comment) = parse_reply(spec.pos, &raw);
        match mv {
            Some(m) if spec.allowed.contains(&m) => {
                return Ok(ClaudeMove {
                    mv: m,
                    comment,
                    eval: parse_eval(&raw),
                    raw,
                    note: None,
                });
            }
            Some(m) => {
                feedback = Some(format!(
                    "{} is legal but not in the list of moves you may choose from this turn. \
                     Reply with a line `MOVE: <uci>` using one of the listed moves.",
                    uci(&m)
                ));
            }
            None => {
                let snippet: String = raw
                    .trim()
                    .chars()
                    .rev()
                    .take(120)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                feedback = Some(format!(
                    "Your previous answer did not contain a legal move (it ended with: \"{snippet}\"). \
                     Reply with a line `MOVE: <uci>` using one of the listed moves."
                ));
            }
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(claude::CANCELLED.into());
        }
    }
    // Claude never produced an allowed move: play the checker's best one, or a random one, so the
    // game can continue.
    let mut rng = level::Rng::new(level::time_seed());
    let (mv, kind) = match spec.checked.first() {
        Some(best) => (best.mv, "the checker's best move"),
        None => (spec.allowed[rng.below(spec.allowed.len())], "a random move"),
    };
    Ok(ClaudeMove {
        mv,
        comment: String::new(),
        eval: None,
        raw,
        note: Some(format!(
            "Claude gave no usable move after 3 tries, so {kind} ({}) was played.",
            uci(&mv)
        )),
    })
}

pub struct Hint {
    pub mv: Option<Move>,
    pub san: Option<String>,
    pub why: String,
    pub eval: Option<Eval>,
    /// Number of moves in the game when the hint was asked (so it is shown only for that position).
    pub at_ply: usize,
}

pub fn hint(
    path: &Path,
    req: &Request,
    pos: &Chess,
    movetext: &str,
    opening: Option<&str>,
    at_ply: usize,
    cancel: &AtomicBool,
) -> Result<Hint, String> {
    let limits = checker::Check {
        depth: 5,
        window: 25,
        time: Duration::from_millis(2500),
    };
    let mut best = checker::check(pos, limits, cancel);
    best.truncate(6);
    let raw = ask(path, &hint_prompt(pos, movetext, opening, &best), req, cancel)?;
    let (mv, _) = parse_reply(pos, &raw);
    let mut why = parse_why(&raw);
    if why.is_empty() {
        why = raw.trim().to_string();
    }
    Ok(Hint {
        mv,
        san: mv.map(|m| SanPlus::from_move(pos.clone(), m).to_string()),
        why,
        eval: parse_eval(&raw),
        at_ply,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use shakmaty::CastlingMode;

    fn pos_from(fen: &str) -> Chess {
        let fen: Fen = fen.parse().unwrap();
        fen.into_position(CastlingMode::Standard).unwrap()
    }

    fn spec_prompt(pos: &Chess, movetext: &str, level_: u8, feedback: Option<&str>) -> String {
        let plan = level::plan(level_);
        let legal: Vec<Move> = pos.legal_moves().into_iter().collect();
        let allowed = level::allowed_moves(&legal, &plan, 3);
        let spec = MoveSpec {
            pos,
            movetext,
            plan: &plan,
            personality: Personality::Rival,
            allowed: &allowed,
            checked: &[],
            memory: "Your earlier games: none lost.\n",
        };
        build_prompt(&spec, feedback)
    }

    #[test]
    fn parses_uci_and_san_replies() {
        let pos = Chess::default();
        let (m, c) = parse_reply(&pos, "I like the center.\nMOVE: e2e4\nCOMMENT: Let's go!");
        assert_eq!(uci(&m.unwrap()), "e2e4");
        assert_eq!(c, "Let's go!");
        let (m, _) = parse_reply(&pos, "**MOVE:** Nf3");
        assert_eq!(uci(&m.unwrap()), "g1f3");
        let (m, _) = parse_reply(&pos, "I'll play d4.");
        assert_eq!(uci(&m.unwrap()), "d2d4");
        let (m, _) = parse_reply(&pos, "MOVE: e2e5");
        assert!(m.is_none());
    }

    #[test]
    fn castling_and_prompt() {
        let pos = pos_from("r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1");
        let (m, _) = parse_reply(&pos, "MOVE: e1g1");
        assert!(m.unwrap().is_castle());
        let (m, _) = parse_reply(&pos, "MOVE: O-O-O");
        assert_eq!(uci(&m.unwrap()), "e1c1");
        let p = spec_prompt(&pos, "(none)", 50, None);
        assert!(p.contains("e1g1"));
    }

    #[test]
    fn parses_en_passant_uci_and_san() {
        let pos = pos_from("rnbqkbnr/ppp1pppp/8/3pP3/8/8/PPPP1PPP/RNBQKBNR w KQkq d6 0 2");
        let (m, _) = parse_reply(&pos, "MOVE: e5d6");
        let m = m.unwrap();
        assert!(m.is_en_passant());
        assert_eq!(uci(&m), "e5d6");
        let (m, _) = parse_reply(&pos, "MOVE: exd6");
        let m = m.unwrap();
        assert!(m.is_en_passant());
        assert_eq!(uci(&m), "e5d6");
    }

    #[test]
    fn parse_reply_lowercase_prefix() {
        let pos = Chess::default();
        let (m, _) = parse_reply(&pos, "move: e2e4");
        assert_eq!(uci(&m.unwrap()), "e2e4");
        let (m, c) = parse_reply(&pos, "Move: d2d4\ncomment: hi there");
        assert_eq!(uci(&m.unwrap()), "d2d4");
        assert_eq!(c, "hi there");
    }

    #[test]
    fn parse_reply_markdown() {
        let pos = pos_from("rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq - 0 1");
        let (m, c) = parse_reply(&pos, "Thinking...\n**MOVE:** `e7e5`\n**COMMENT:** Symmetry!");
        assert_eq!(uci(&m.unwrap()), "e7e5");
        assert_eq!(c, "Symmetry!");
        let (m, _) = parse_reply(&pos, "## MOVE: **Nc6**");
        assert_eq!(uci(&m.unwrap()), "b8c6");
    }

    #[test]
    fn parse_reply_zero_castling() {
        let pos = pos_from("r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1");
        let (m, _) = parse_reply(&pos, "MOVE: 0-0");
        let m = m.unwrap();
        assert!(m.is_castle());
        assert_eq!(uci(&m), "e1g1");
        let (m, _) = parse_reply(&pos, "MOVE: 0-0-0");
        assert_eq!(uci(&m.unwrap()), "e1c1");
    }

    #[test]
    fn parse_reply_without_move_is_none() {
        let pos = Chess::default();
        let (m, c) = parse_reply(&pos, "I'm not sure what to play here, sorry.");
        assert!(m.is_none());
        assert!(c.is_empty());
        let (m, _) = parse_reply(&pos, "");
        assert!(m.is_none());
        let (m, _) = parse_reply(&pos, "MOVE:");
        assert!(m.is_none());
    }

    #[test]
    fn parse_reply_non_ascii_does_not_panic() {
        let pos = Chess::default();
        let (m, _) = parse_reply(&pos, "MOVE: é");
        assert!(m.is_none());
        let (m, _) = parse_reply(&pos, "MOVE:é");
        assert!(m.is_none());
        let (_, c) = parse_reply(&pos, "COMMENT: très bien ♞\nMOVE: e2e4");
        assert_eq!(c, "très bien ♞");
        let (m, _) = parse_reply(&pos, "ÉÉÉ MOVE: e2e4 — «e4» 🙂");
        let _ = m;
        let (m, _) = parse_reply(&pos, "MÖVE: e2e4");
        assert_eq!(uci(&m.unwrap()), "e2e4");
        let (m, _) = parse_reply(&pos, "ﬀ MOVE: e2e4\nİMOVE: d2d4\nMOVE: ñ e2e4");
        assert!(m.is_some());
        let _ = parse_eval("EVAL: é");
        let _ = parse_eval("ÉVAL: +1");
        let _ = parse_why("WHY: ünïcode\nmore");
    }

    #[test]
    fn prompt_lists_legal_moves_and_feedback() {
        let pos = Chess::default();
        let p = spec_prompt(&pos, "1. e4 e5 2. Nf3", 50, Some("Try again"));
        assert!(p.contains("1. e4 e5 2. Nf3"));
        assert!(p.contains("IMPORTANT: Try again"));
        assert!(p.contains("g1f3"));
        assert!(p.contains("Nf3"));
        assert!(p.contains("EVAL:"));
        assert!(p.contains("trash talk"));
        assert!(p.contains("1600 Elo"));
        assert!(p.contains("none lost.\nUse them the way a regular opponent would"));
        let p = spec_prompt(&pos, "(none — this is the first move)", 100, None);
        assert!(p.contains("first move"));
        assert!(!p.contains("IMPORTANT"));
        assert!(p.contains("full strength"));
        assert!(!p.contains("may choose from this turn"));
        // At level 5 only a shortlist is offered.
        let p = spec_prompt(&pos, "-", 5, None);
        assert!(p.contains("may choose from this turn"));
        assert!(p.contains("beginner"));
    }

    #[test]
    fn checked_moves_replace_the_plain_list() {
        let pos = Chess::default();
        let plan = level::plan(60);
        let checked = checker::check(&pos, plan.check.unwrap(), &AtomicBool::new(false));
        let allowed: Vec<Move> = checked.iter().map(|c| c.mv).collect();
        let spec = MoveSpec {
            pos: &pos,
            movetext: "-",
            plan: &plan,
            personality: Personality::Balanced,
            allowed: &allowed,
            checked: &checked,
            memory: "",
        };
        let p = build_prompt(&spec, None);
        assert!(p.contains("- e2e4 (e4): "));
        assert!(!p.contains("Same moves in UCI"));
        assert!(p.contains("really on the board and who is ahead>"));
        assert!(hint_prompt(&pos, "-", None, &checked).contains("- e2e4 (e4): "));
    }

    #[test]
    fn illegal_move_line_is_not_replaced_by_reasoning() {
        let pos = Chess::default();
        // e2e5 is illegal; d4 appears in the reasoning but must not be played instead.
        let (m, _) = parse_reply(&pos, "I considered d4 and Nf3.\nMOVE: e2e5\nCOMMENT: hi");
        assert!(m.is_none());
        // Squares in the comment are ignored by the fallback.
        let (m, _) = parse_reply(&pos, "Thinking...\nCOMMENT: watch out for e4");
        assert!(m.is_none());
        // ...and so is the EVAL line.
        let (m, _) = parse_reply(&pos, "Thinking...\nEVAL: +0.3");
        assert!(m.is_none());
    }

    #[test]
    fn parses_evaluations() {
        assert_eq!(parse_eval("MOVE: e2e4\nEVAL: +0.8\nCOMMENT: x"), Some(Eval::Pawns(0.8)));
        assert_eq!(parse_eval("**EVAL:** -1.5 (Black is better)"), Some(Eval::Pawns(-1.5)));
        assert_eq!(parse_eval("eval: 0.00"), Some(Eval::Pawns(0.0)));
        assert_eq!(parse_eval("EVAL: M3"), Some(Eval::Mate(3)));
        assert_eq!(parse_eval("EVAL: -M2"), Some(Eval::Mate(-2)));
        assert_eq!(parse_eval("EVAL: #4"), Some(Eval::Mate(4)));
        assert_eq!(parse_eval("EVAL: −2.0"), Some(Eval::Pawns(-2.0)));
        assert_eq!(parse_eval("EVAL: equal"), None);
        assert_eq!(parse_eval("no eval here"), None);
        assert_eq!(parse_eval("EVAL: NaN"), None);
    }

    #[test]
    fn hint_answer_is_parsed() {
        let pos = Chess::default();
        let raw = "Let me think.\nMOVE: e2e4\nEVAL: +0.3\nWHY: It takes the center.\nIt also frees the bishop.";
        let (m, _) = parse_reply(&pos, raw);
        assert_eq!(uci(&m.unwrap()), "e2e4");
        assert_eq!(parse_why(raw), "It takes the center. It also frees the bishop.");
        assert!(hint_prompt(&pos, "-", Some("Italian Game"), &[]).contains("Italian Game"));
    }

    #[test]
    fn review_lines_map_to_moves() {
        let sans: Vec<String> = ["e4", "e5", "Nf3", "Nc6", "Bc4", "Nd4", "Nxe5"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(locate_move("2. Nf3", 0, &sans), Some(2));
        assert_eq!(locate_move("3... Nd4", 0, &sans), Some(5));
        assert_eq!(locate_move("3...Nd4", 0, &sans), Some(5));
        assert_eq!(locate_move("4. Nxe5?", 0, &sans), Some(6));
        // Wrong number, right move: found by SAN.
        assert_eq!(locate_move("9. Bc4", 0, &sans), Some(4));
        assert_eq!(locate_move("nonsense", 0, &sans), None);
        let reply = "Here goes.\n**BEST:** 2. Nf3 | Develops with tempo.\nMISTAKE: 4. Nxe5 | Nc3 | Walks into Qg5.\nSUMMARY: A sharp game.";
        let r = parse_review(reply, 0, &sans);
        assert_eq!(r.items.len(), 2);
        assert_eq!(r.items[0].kind, ReviewKind::Best);
        assert_eq!(r.items[0].move_index, Some(2));
        assert_eq!(r.items[1].better.as_deref(), Some("Nc3"));
        assert_eq!(r.items[1].move_index, Some(6));
        assert_eq!(r.items[1].text, "Walks into Qg5.");
        assert_eq!(r.summary, "A sharp game.");
        // Games that start from Black's move (position editor) are numbered correctly.
        let sans2: Vec<String> = ["e5", "Nf3"].iter().map(|s| s.to_string()).collect();
        assert_eq!(locate_move("1... e5", 1, &sans2), Some(0));
        assert_eq!(locate_move("2. Nf3", 1, &sans2), Some(1));
    }

    /// A stand-in CLI that only knows the plain model names, like an older Claude Code.
    #[cfg(unix)]
    #[test]
    fn older_cli_gets_the_plain_model_name() {
        use std::os::unix::fs::PermissionsExt;
        let path = std::env::temp_dir().join(format!("cvc-old-cli-{}.sh", std::process::id()));
        let script = "#!/bin/sh\ncat >/dev/null\ncase \"$3\" in claude-*) echo unknown model >&2; exit 1;; esac\necho \"$3 $CLAUDE_CODE_EFFORT_LEVEL\"\n";
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let req = request_for(&level::plan(100), "auto");
        let out = ask(&path, "hi", &req, &AtomicBool::new(false));
        std::fs::remove_file(&path).unwrap();
        assert_eq!(out.unwrap().trim(), "opus high");
    }

    #[test]
    fn request_follows_level_and_model_setting() {
        let r = request_for(&level::plan(100), "auto");
        assert_eq!(r.model, "claude-opus-5-6");
        assert!(r.envs.contains(&(EFFORT_ENV.to_string(), "high".to_string())));
        let r = request_for(&level::plan(5), "auto");
        assert_eq!(r.model, "haiku");
        assert!(r.envs.contains(&(EFFORT_ENV.to_string(), "low".to_string())));
        let r = request_for(&level::plan(5), "sonnet");
        assert_eq!(r.model, "claude-sonnet-5-6");
        let r = request_for(&level::plan(5), "");
        assert_eq!(r.model, "");
        assert_eq!(coach_request("auto").model, "claude-sonnet-5-6");
    }

    #[test]
    fn chat_prompt_includes_history_and_question() {
        let pos = Chess::default();
        let hist = vec![("Hi?".to_string(), "Hello!".to_string())];
        let p = chat_prompt(
            &pos,
            "-",
            None,
            Color::Black,
            Personality::Defensive,
            "Old games.\n",
            &hist,
            "Why e5?",
        );
        assert!(p.contains("Old games."));
        assert!(p.contains("Human: Hi?\nYou: Hello!"));
        assert!(p.ends_with("Human: Why e5?\nYou:"));
        assert!(p.contains("You play Black"));
    }
}
