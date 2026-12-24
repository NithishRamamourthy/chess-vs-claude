//! Writing and reading games in PGN.

use shakmaty::fen::Fen;
use shakmaty::san::SanPlus;
use shakmaty::{CastlingMode, Chess, Position};

use crate::game::{Eval, Game, fen};

/// Write a game as PGN. `headers` come first, in order; Result/FEN/SetUp are added as needed.
pub fn write(game: &Game, headers: &[(&str, String)]) -> String {
    let result = match &game.result {
        Some(r) => r.pgn(),
        None => "*",
    };
    let mut out = String::new();
    for (k, v) in headers {
        out.push_str(&format!("[{k} \"{}\"]\n", escape(v)));
    }
    out.push_str(&format!("[Result \"{result}\"]\n"));
    if !game.starts_from_standard() {
        out.push_str("[SetUp \"1\"]\n");
        out.push_str(&format!("[FEN \"{}\"]\n", fen(game.start())));
    }
    out.push('\n');

    let mut tokens: Vec<String> = Vec::new();
    let start = game.start_ply();
    for (i, p) in game.moves.iter().enumerate() {
        let ply = start + i;
        if ply % 2 == 0 {
            tokens.push(format!("{}.", ply / 2 + 1));
        } else if i == 0 || game.moves[i - 1].comment.is_some() || game.moves[i - 1].eval.is_some() {
            tokens.push(format!("{}...", ply / 2 + 1));
        }
        tokens.push(p.san.clone());
        let mut note = Vec::new();
        match p.eval {
            Some(Eval::Pawns(v)) => note.push(format!("[%eval {v:.2}]")),
            Some(Eval::Mate(n)) => note.push(format!("[%eval #{n}]")),
            None => {}
        }
        if let Some(c) = &p.comment {
            if !c.trim().is_empty() {
                note.push(c.replace(['{', '}'], ""));
            }
        }
        if !note.is_empty() {
            tokens.push(format!("{{{}}}", note.join(" ")));
        }
    }
    tokens.push(result.to_string());

    // Wrap at about 80 columns.
    let mut line = String::new();
    for t in tokens {
        if !line.is_empty() && line.len() + 1 + t.len() > 80 {
            out.push_str(&line);
            out.push('\n');
            line.clear();
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(&t);
    }
    out.push_str(&line);
    out.push('\n');
    out
}

fn escape(v: &str) -> String {
    v.replace('\\', "\\\\").replace('"', "\\\"")
}

/// A game read from PGN.
pub struct Parsed {
    pub headers: Vec<(String, String)>,
    pub game: Game,
}

impl Parsed {
    pub fn header(&self, key: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }
}

/// Take commands like `[%eval 0.35]` out of a comment. Returns the rest and the evaluation.
fn take_commands(comment: &str) -> (String, Option<Eval>) {
    let mut rest = String::new();
    let mut eval = None;
    let mut s = comment;
    while let Some(a) = s.find("[%") {
        let Some(len) = s[a..].find(']') else { break };
        if let Some(v) = s[a + 2..a + len].strip_prefix("eval ") {
            let v = v.split(',').next().unwrap_or("").trim();
            eval = match v.strip_prefix('#') {
                Some(n) => n.parse().ok().map(Eval::Mate),
                None => v.parse().ok().filter(|p: &f32| p.is_finite()).map(Eval::Pawns),
            };
        }
        rest.push_str(&s[..a]);
        s = &s[a + len + 1..];
    }
    rest.push_str(s);
    (rest.split_whitespace().collect::<Vec<_>>().join(" "), eval)
}

/// Split the first game in a PGN text into its headers and its move text.
pub fn split(text: &str) -> (Vec<(String, String)>, String) {
    let text = text.trim_start_matches('\u{feff}');
    let mut headers = Vec::new();
    let mut body = String::new();
    let mut in_body = false;
    for line in text.lines() {
        let t = line.trim();
        if !in_body && t.starts_with('[') && t.ends_with(']') {
            if let Some((k, v)) = parse_header(t) {
                headers.push((k, v));
            }
            continue;
        }
        if !in_body && t.is_empty() {
            continue;
        }
        if in_body && t.starts_with('[') && t.ends_with(']') && parse_header(t).is_some() {
            break; // next game
        }
        in_body = true;
        if t.starts_with('%') {
            continue; // escape line
        }
        body.push_str(line);
        body.push('\n');
    }
    (headers, body)
}

/// Read the first game in a PGN text. Comments after a move are kept as that move's comment.
pub fn parse(text: &str) -> Result<Parsed, String> {
    let (headers, body) = split(text);
    let start: Chess = match headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("FEN")) {
        Some((_, f)) => {
            let fen: Fen = f.parse().map_err(|e| format!("Bad FEN header: {e}"))?;
            fen.into_position(CastlingMode::Standard)
                .or_else(|e| e.ignore_invalid_castling_rights())
                .or_else(|e| e.ignore_too_much_material())
                .or_else(|e| e.ignore_impossible_check())
                .map_err(|e| format!("Bad FEN header: {e}"))?
        }
        None => Chess::default(),
    };
    let mut game = Game::from_position(start);

    let chars: Vec<char> = body.chars().collect();
    let mut i = 0;
    let mut depth = 0; // variation nesting
    while i < chars.len() {
        let c = chars[i];
        match c {
            '{' => {
                let end = chars[i..]
                    .iter()
                    .position(|&c| c == '}')
                    .map(|p| i + p)
                    .unwrap_or(chars.len());
                let comment: String = chars[i + 1..end].iter().collect();
                let (comment, eval) = take_commands(&comment);
                if depth == 0 {
                    if let Some(last) = game.moves.last_mut() {
                        last.eval = eval.or(last.eval);
                        if !comment.is_empty() {
                            last.comment = Some(match last.comment.take() {
                                Some(prev) => format!("{prev} {comment}"),
                                None => comment,
                            });
                        }
                    }
                }
                i = end + 1;
            }
            ';' => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            }
            '(' => {
                depth += 1;
                i += 1;
            }
            ')' => {
                depth = (depth - 1).max(0);
                i += 1;
            }
            c if c.is_whitespace() => i += 1,
            _ => {
                let start_i = i;
                while i < chars.len() && !chars[i].is_whitespace() && !"{}();".contains(chars[i]) {
                    i += 1;
                }
                let tok: String = chars[start_i..i].iter().collect();
                if depth > 0 {
                    continue;
                }
                if matches!(tok.as_str(), "1-0" | "0-1" | "1/2-1/2" | "*") {
                    break;
                }
                // Strip move numbers like "12." / "12..." (possibly glued to the move).
                let tok = tok
                    .trim_start_matches(|c: char| c.is_ascii_digit())
                    .trim_start_matches('.');
                let tok = tok.trim_start_matches('…');
                if tok.is_empty() || tok.starts_with('$') {
                    continue;
                }
                let clean = tok.trim_end_matches(['!', '?']).replace('0', "O");
                let san: SanPlus = clean
                    .parse()
                    .map_err(|_| format!("Could not read the move \"{tok}\" (after {} moves)", game.moves.len()))?;
                if game.result.is_some() {
                    return Err(format!("The move \"{tok}\" comes after the game was already over"));
                }
                let m = san
                    .san
                    .to_move(game.pos())
                    .map_err(|_| format!("\"{tok}\" is not a legal move (after {} moves)", game.moves.len()))?;
                game.play(m, None);
            }
        }
    }
    Ok(Parsed { headers, game })
}

fn parse_header(t: &str) -> Option<(String, String)> {
    let inner = t.strip_prefix('[')?.strip_suffix(']')?.trim();
    let (k, rest) = inner.split_once(char::is_whitespace)?;
    let v = rest.trim().strip_prefix('"')?.strip_suffix('"')?;
    Some((k.to_string(), v.replace("\\\"", "\"").replace("\\\\", "\\")))
}

/// Does the parsed game's position allow play to continue?
pub fn is_playable(g: &Game) -> bool {
    g.result.is_none() && !g.pos().legal_moves().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::uci;
    use shakmaty::uci::UciMove;

    fn play(game: &mut Game, u: &str, comment: Option<&str>) {
        let m = u.parse::<UciMove>().unwrap().to_move(game.pos()).unwrap();
        game.play(m, comment.map(str::to_string));
    }

    #[test]
    fn round_trip_with_comments() {
        let mut g = Game::default();
        play(&mut g, "e2e4", None);
        play(&mut g, "e7e5", Some("Classic {reply}"));
        play(&mut g, "g1f3", None);
        play(&mut g, "b8c6", Some("Defending."));
        let text = write(&g, &[("Event", "Test \"game\"".into()), ("White", "You".into())]);
        assert!(text.contains("[Event \"Test \\\"game\\\"\"]"));
        assert!(text.contains("[Result \"*\"]"));
        assert!(text.contains("1. e4 e5 {Classic reply} 2. Nf3 Nc6 {Defending.} *"));
        let p = parse(&text).unwrap();
        assert_eq!(p.header("Event"), Some("Test \"game\""));
        assert_eq!(p.game.sans(), g.sans());
        assert_eq!(p.game.moves[1].comment.as_deref(), Some("Classic reply"));
        assert!(p.game.moves[0].comment.is_none());
    }

    #[test]
    fn evaluations_round_trip() {
        let mut g = Game::default();
        play(&mut g, "e2e4", None);
        play(&mut g, "e7e5", Some("Hello"));
        g.moves[1].eval = Some(Eval::Pawns(-0.3));
        play(&mut g, "g1f3", None);
        play(&mut g, "b8c6", None);
        g.moves[3].eval = Some(Eval::Mate(-2));
        let text = write(&g, &[]);
        assert!(text.contains("e5 {[%eval -0.30] Hello} 2. Nf3 Nc6 {[%eval #-2]}"));
        let p = parse(&text).unwrap().game;
        assert_eq!(p.moves[1].eval, Some(Eval::Pawns(-0.3)));
        assert_eq!(p.moves[1].comment.as_deref(), Some("Hello"));
        assert_eq!(p.moves[3].eval, Some(Eval::Mate(-2)));
        assert_eq!(p.moves[3].comment, None);
        assert_eq!(take_commands("a [%clk 0:01] b [%eval"), ("a b [%eval".into(), None));
    }

    #[test]
    fn reads_messy_pgn() {
        let text = "\u{feff}[Event \"x\"]\n[Site \"?\"]\n\n1.e4 e5 2.Nf3!? (2. Nc3 Nf6 {side line}) Nc6 $1 ; a note\n3.Bb5 a6 4.Ba4 Nf6 5.0-0 Be7 1/2-1/2\n";
        let p = parse(text).unwrap();
        assert_eq!(p.game.moves.len(), 10);
        assert_eq!(p.game.moves[8].san, "O-O");
        assert_eq!(uci(&p.game.moves[2].mv), "g1f3");
    }

    #[test]
    fn custom_start_position_round_trips() {
        let fen: Fen = "4k3/8/8/8/8/8/4P3/4K3 b - - 0 7".parse().unwrap();
        let start: Chess = fen.into_position(CastlingMode::Standard).unwrap();
        let mut g = Game::from_position(start);
        play(&mut g, "e8d7", None);
        play(&mut g, "e2e4", None);
        let text = write(&g, &[]);
        assert!(text.contains("[FEN \"4k3/8/8/8/8/8/4P3/4K3 b - - 0 7\"]"));
        assert!(text.contains("7... Kd7 8. e4"));
        let p = parse(&text).unwrap();
        assert_eq!(p.game.sans(), vec!["Kd7", "e4"]);
        assert_eq!(fen_of(&p.game), fen_of(&g));
    }

    fn fen_of(g: &Game) -> String {
        crate::game::fen(g.pos())
    }

    #[test]
    fn illegal_moves_are_reported() {
        assert!(parse("1. e4 e5 2. Ke3").is_err());
        assert!(parse("1. e4 zz9").is_err());
        let p = parse("").unwrap();
        assert!(p.game.moves.is_empty());
    }

    #[test]
    fn finished_game_has_result() {
        let p = parse("1. f3 e5 2. g4 Qh4# 0-1").unwrap();
        assert_eq!(p.game.result.as_ref().unwrap().pgn(), "0-1");
        assert!(!is_playable(&p.game));
        let text = write(&p.game, &[]);
        assert!(text.trim_end().ends_with("Qh4# 0-1"));
    }
}
