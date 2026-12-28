//! Every move each side could make in a position, for the "Show all moves" arcs.

use shakmaty::fen::Fen;
use shakmaty::san::SanPlus;
use shakmaty::{CastlingMode, Chess, Color, Position, Square};

use crate::game::{fen, uci_squares};
use crate::openings;

#[derive(Clone, Debug, PartialEq)]
pub struct Reach {
    pub color: Color,
    pub from: Square,
    pub to: Square,
    /// The move as it's written, with `=?` for a promotion (one entry covers all four).
    pub san: String,
    pub capture: bool,
    /// The named opening this move leads to, if there is one.
    pub opening: Option<String>,
}

/// The position with the move handed to `color`. `None` while the side to move is in check,
/// because skipping its turn would then have no meaning.
fn as_if_turn(pos: &Chess, color: Color) -> Option<Chess> {
    if pos.turn() == color {
        return Some(pos.clone());
    }
    if pos.is_check() {
        return None;
    }
    let text = fen(pos);
    let mut parts: Vec<&str> = text.split(' ').collect();
    parts[1] = if color == Color::White { "w" } else { "b" };
    parts[3] = "-";
    parts.join(" ").parse::<Fen>().ok()?.into_position(CastlingMode::Standard).ok()
}

pub fn moves(pos: &Chess, color: Color) -> Vec<Reach> {
    let Some(p) = as_if_turn(pos, color) else {
        return Vec::new();
    };
    let real = pos.turn() == color;
    let mut out: Vec<Reach> = Vec::new();
    for m in &p.legal_moves() {
        let (Some(from), to) = uci_squares(m) else { continue };
        if out.iter().any(|r| r.from == from && r.to == to) {
            continue;
        }
        let mut san = SanPlus::from_move(p.clone(), *m).to_string();
        if let Some(i) = san.find('=') {
            san.replace_range(i.., "=?");
        }
        let opening = if real {
            let mut next = p.clone();
            next.play_unchecked(*m);
            openings::lookup(&[next]).map(|o| o.name)
        } else {
            None
        };
        out.push(Reach {
            color,
            from,
            to,
            san,
            capture: m.is_capture(),
            opening,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pos(s: &str) -> Chess {
        s.parse::<Fen>().unwrap().into_position(CastlingMode::Standard).unwrap()
    }

    #[test]
    fn both_sides_from_the_start() {
        let p = Chess::default();
        let w = moves(&p, Color::White);
        assert_eq!(w.len(), 20);
        let e4 = w.iter().find(|m| m.san == "e4").unwrap();
        assert_eq!(e4.opening.as_deref(), Some("King's Pawn Game"));
        let b = moves(&p, Color::Black);
        assert_eq!(b.len(), 20);
        assert!(b.iter().all(|m| m.opening.is_none() && m.color == Color::Black));
    }

    #[test]
    fn the_other_side_is_hidden_during_check() {
        let p = pos("4k3/8/8/8/8/8/4q3/4K3 w - - 0 1");
        let w = moves(&p, Color::White);
        assert_eq!(w.len(), 1);
        assert!(w[0].capture);
        assert!(moves(&p, Color::Black).is_empty());
    }

    #[test]
    fn promotions_share_one_arc_and_castling_ends_on_the_kings_square() {
        let p = pos("3rk3/2P5/8/8/8/8/8/4K2R w K - 0 1");
        let w = moves(&p, Color::White);
        let mut promo: Vec<&str> = w.iter().filter(|m| m.from == Square::C7).map(|m| m.san.as_str()).collect();
        promo.sort();
        assert_eq!(promo, ["c8=?", "cxd8=?"]);
        assert_eq!(w.iter().find(|m| m.san.starts_with("O-O")).unwrap().to, Square::G1);
    }

    #[test]
    fn en_passant_is_only_for_the_side_to_move() {
        let p = pos("4k3/8/8/3pP3/8/8/8/4K3 w - d6 0 2");
        assert!(moves(&p, Color::White).iter().any(|m| m.san == "exd6" && m.capture));
        assert!(!moves(&p, Color::Black).is_empty());
    }
}
