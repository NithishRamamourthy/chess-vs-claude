//! Opening names, from the lichess chess-openings list (public domain, CC0).
//! Positions are matched (not move orders), so transpositions are recognised too.

use std::collections::HashMap;
use std::sync::OnceLock;

use shakmaty::san::SanPlus;
use shakmaty::{Chess, Position};

use crate::game::repetition_key;

const DATA: &str = include_str!("../assets/openings.tsv");

#[derive(Clone, Debug, PartialEq)]
pub struct Opening {
    pub eco: String,
    pub name: String,
}

fn table() -> &'static HashMap<String, Opening> {
    static TABLE: OnceLock<HashMap<String, Opening>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut map = HashMap::new();
        for line in DATA.lines().skip(1) {
            let mut cols = line.split('\t');
            let (Some(eco), Some(name), Some(pgn)) = (cols.next(), cols.next(), cols.next()) else {
                continue;
            };
            let mut pos = Chess::default();
            let mut ok = true;
            for tok in pgn.split_whitespace() {
                if tok.ends_with('.') {
                    continue;
                }
                let Ok(san) = tok.parse::<SanPlus>() else {
                    ok = false;
                    break;
                };
                let Ok(m) = san.san.to_move(&pos) else {
                    ok = false;
                    break;
                };
                pos.play_unchecked(m);
            }
            if ok {
                // Later (more specific) lines for the same position win; the file lists the
                // general name first.
                map.insert(
                    repetition_key(&pos),
                    Opening {
                        eco: eco.to_string(),
                        name: name.to_string(),
                    },
                );
            }
        }
        map
    })
}

/// Build the table ahead of time (call from a background thread at start-up).
pub fn warm_up() {
    let _ = table();
}

/// The most specific named opening reached in this game.
pub fn lookup(positions: &[Chess]) -> Option<Opening> {
    let t = table();
    positions.iter().rev().find_map(|p| t.get(&repetition_key(p)).cloned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use shakmaty::uci::UciMove;

    fn line(ucis: &[&str]) -> Vec<Chess> {
        let mut pos = Chess::default();
        let mut all = vec![pos.clone()];
        for u in ucis {
            let m = u.parse::<UciMove>().unwrap().to_move(&pos).unwrap();
            pos.play_unchecked(m);
            all.push(pos.clone());
        }
        all
    }

    #[test]
    fn names_common_openings() {
        assert!(table().len() > 3000, "only {} openings loaded", table().len());
        let o = lookup(&line(&["e2e4", "e7e5", "g1f3", "b8c6", "f1b5"])).unwrap();
        assert_eq!(o.eco, "C60");
        assert!(o.name.starts_with("Ruy Lopez"), "{}", o.name);
        let o = lookup(&line(&["e2e4", "c7c5"])).unwrap();
        assert!(o.name.starts_with("Sicilian Defense"), "{}", o.name);
        assert!(lookup(&line(&[])).is_none());
    }

    #[test]
    fn keeps_last_known_name_after_leaving_book() {
        let o = lookup(&line(&["e2e4", "e7e5", "g1f3", "b8c6", "f1c4", "a7a6", "h2h3", "h7h6"])).unwrap();
        assert!(o.name.contains("Italian") || o.name.contains("Bishop"), "{}", o.name);
    }

    #[test]
    fn recognises_transpositions() {
        // Nimzo-Indian reached by an English move order.
        let a = lookup(&line(&["d2d4", "g8f6", "c2c4", "e7e6", "b1c3", "f8b4"])).unwrap();
        let b = lookup(&line(&["c2c4", "e7e6", "b1c3", "g8f6", "d2d4", "f8b4"])).unwrap();
        assert_eq!(a.eco, "E20");
        assert_eq!(a, b);
    }
}
