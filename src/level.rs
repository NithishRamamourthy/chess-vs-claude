//! Difficulty levels (5 to 100 in steps of 5) and Claude's personalities.
//!
//! Each level sets how much "thinking capacity" Claude gets:
//! - the model (when the model setting is "Auto"),
//! - how hard the model thinks, passed to the CLI as `CLAUDE_CODE_EFFORT_LEVEL`,
//! - how hard the prompt asks Claude to analyse, and the playing strength it aims for,
//! - and at the lowest levels, a random shortlist of legal moves to choose from, so Claude
//!   misses things the way a beginner does,
//! - from level 30, how strictly the move checker rules out moves that lose too much.

use std::time::Duration;

use shakmaty::Move;

use crate::checker::Check;

pub const MIN_LEVEL: u8 = 5;
pub const MAX_LEVEL: u8 = 100;
pub const STEP: u8 = 5;
pub const DEFAULT_LEVEL: u8 = 50;

/// The exact models behind the names "sonnet" and "opus" in the settings and the level table.
/// They need Claude Code 2.1.354 or later; older versions get the plain name instead.
pub const SONNET: &str = "claude-sonnet-5-6";
pub const OPUS: &str = "claude-opus-5-6";

/// Round any number to a valid level.
pub fn clamp_level(l: i64) -> u8 {
    let l = l.clamp(MIN_LEVEL as i64, MAX_LEVEL as i64) as u8;
    ((l + STEP / 2) / STEP * STEP).clamp(MIN_LEVEL, MAX_LEVEL)
}

/// Everything a level changes.
#[derive(Clone, Debug, PartialEq)]
pub struct LevelPlan {
    pub level: u8,
    /// Rough playing strength Claude is asked to aim for.
    pub rating: u32,
    /// Model used when the model setting is "Auto".
    pub model: &'static str,
    /// How hard Claude thinks: "low", "medium" or "high".
    pub effort: &'static str,
    /// Share of the legal moves Claude may choose from (1.0 = all of them).
    pub move_share: f32,
    /// How Claude's moves are checked before it chooses (`None` = not at all).
    pub check: Option<Check>,
    /// How many seconds to wait for an answer.
    pub timeout_secs: u64,
    /// How hard the prompt asks Claude to analyse.
    pub analysis: &'static str,
    /// Short name for the band, for the UI.
    pub band: &'static str,
}

pub fn plan(level: u8) -> LevelPlan {
    let level = clamp_level(level as i64);
    let rating = 400 + 24 * level as u32;
    let model = match level {
        ..=30 => "haiku",
        31..=65 => "sonnet",
        _ => "opus",
    };
    let effort = match level {
        ..=45 => "low",
        46..=85 => "medium",
        _ => "high",
    };
    let move_share = if level < 30 {
        0.25 + (level - 5) as f32 * 0.03
    } else {
        1.0
    };
    let check = (level >= 30).then(|| Check {
        depth: match level {
            ..=40 => 2,
            45..=55 => 3,
            60..=75 => 4,
            80..=90 => 5,
            _ => 6,
        },
        window: if level <= 60 {
            200 - (level as i32 - 30) * 14 / 3
        } else {
            60 - (level as i32 - 60) * 6 / 5
        },
        time: Duration::from_millis(if level < 80 { 1500 } else { 3000 }),
    });
    let (band, analysis) = match level {
        ..=25 => (
            "Beginner",
            "Play quickly and casually, like a beginner. Go with your first instinct; don't \
             calculate, and it is fine to miss tactics.",
        ),
        30..=50 => (
            "Club player",
            "Play like a club player. Before you choose, check that your move doesn't leave a \
             piece hanging and look for simple one-move tactics for both sides.",
        ),
        55..=75 => (
            "Strong club player",
            "Play like a strong club player. Consider two or three candidate moves, check your \
             opponent's threats, and calculate forcing lines (checks, captures, threats) a few \
             moves deep before you choose.",
        ),
        _ => (
            "Master",
            "Play at full strength, like a master. Think carefully: list the candidate moves, \
             calculate the forcing lines deeply, check your opponent's best replies to each, and \
             weigh long-term plans (king safety, pawn structure, piece activity) before you choose.",
        ),
    };
    LevelPlan {
        level,
        rating,
        model,
        effort,
        move_share,
        check,
        timeout_secs: 240 + 3 * level as u64,
        analysis,
        band,
    }
}

impl LevelPlan {
    /// One line for the UI describing what this level sets.
    pub fn summary(&self) -> String {
        let share = if self.move_share < 1.0 {
            format!(", picks from {:.0}% of its moves", self.move_share * 100.0)
        } else if let Some(c) = &self.check {
            format!(", moves checked {} turns ahead", c.depth)
        } else {
            String::new()
        };
        format!(
            "{} · aims for ~{} Elo · Auto model: {} · {} thinking{}",
            self.band,
            self.rating,
            model_label(self.model),
            self.effort,
            share
        )
    }
}

pub fn model_label(id: &str) -> &'static str {
    match id {
        "haiku" => "Haiku",
        "sonnet" | SONNET => "Sonnet 5.6",
        "opus" | OPUS => "Opus 5.6",
        _ => "CLI default",
    }
}

/// A small, deterministic random generator (xorshift), so tests can use fixed seeds.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.max(1).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    pub fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

pub fn time_seed() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(42)
}

/// The moves Claude may choose from at this level: all of them from level 30 up, and a random
/// shortlist (at least 3 moves) below that.
pub fn allowed_moves(legal: &[Move], plan: &LevelPlan, seed: u64) -> Vec<Move> {
    if plan.move_share >= 1.0 || legal.len() <= 3 {
        return legal.to_vec();
    }
    let keep = ((legal.len() as f32 * plan.move_share).ceil() as usize).clamp(3, legal.len());
    let mut pool = legal.to_vec();
    let mut rng = Rng::new(seed);
    // Partial Fisher–Yates shuffle.
    for i in 0..keep {
        let j = i + rng.below(pool.len() - i);
        pool.swap(i, j);
    }
    pool.truncate(keep);
    // Keep the original (engine) order so the prompt reads naturally.
    legal.iter().filter(|m| pool.contains(m)).copied().collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Personality {
    Balanced,
    Aggressive,
    Defensive,
    Rival,
    Mentor,
}

impl Personality {
    pub const ALL: [Personality; 5] = [
        Personality::Balanced,
        Personality::Aggressive,
        Personality::Defensive,
        Personality::Rival,
        Personality::Mentor,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Personality::Balanced => "Balanced",
            Personality::Aggressive => "Aggressive",
            Personality::Defensive => "Defensive",
            Personality::Rival => "Trash-talking rival",
            Personality::Mentor => "Friendly mentor",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Personality::Balanced => "balanced",
            Personality::Aggressive => "aggressive",
            Personality::Defensive => "defensive",
            Personality::Rival => "rival",
            Personality::Mentor => "mentor",
        }
    }

    pub fn from_id(s: &str) -> Personality {
        Self::ALL
            .into_iter()
            .find(|p| p.id() == s.trim())
            .unwrap_or(Personality::Balanced)
    }

    /// How this personality chooses moves.
    pub fn style(self) -> &'static str {
        match self {
            Personality::Balanced => "Your style is balanced: just play good, sound chess.",
            Personality::Aggressive => {
                "Your style is aggressive: prefer active, attacking moves, seize the initiative, \
                 open lines toward the enemy king, and don't shy away from sacrifices that give a \
                 strong attack."
            }
            Personality::Defensive => {
                "Your style is solid and defensive: prefer safe moves, keep your king well \
                 protected, avoid creating weaknesses, neutralise threats early, and trade pieces \
                 when you are ahead."
            }
            Personality::Rival => {
                "Your style is competitive and confident: you play to win and like to set your \
                 opponent problems."
            }
            Personality::Mentor => {
                "Your style is principled and instructive: play clear, classical chess (develop, \
                 control the center, keep the king safe) that is easy to learn from."
            }
        }
    }

    /// How this personality talks in its comments.
    pub fn voice(self) -> &'static str {
        match self {
            Personality::Balanced => "one short, friendly sentence to your opponent about the game",
            Personality::Aggressive => "one short, bold and confident sentence about your attack",
            Personality::Defensive => "one short, calm and cautious sentence about the position",
            Personality::Rival => {
                "one short line of playful trash talk, cheeky and competitive but never mean, \
                 rude or offensive"
            }
            Personality::Mentor => {
                "one or two short, encouraging sentences that explain the idea behind your move \
                 in plain words"
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shakmaty::{Chess, Position};

    #[test]
    fn levels_round_to_steps_of_five() {
        assert_eq!(clamp_level(0), 5);
        assert_eq!(clamp_level(5), 5);
        assert_eq!(clamp_level(7), 5);
        assert_eq!(clamp_level(8), 10);
        assert_eq!(clamp_level(52), 50);
        assert_eq!(clamp_level(100), 100);
        assert_eq!(clamp_level(500), 100);
    }

    #[test]
    fn thinking_capacity_grows_with_every_level() {
        let plans: Vec<LevelPlan> = (1..=20).map(|i| plan(i * 5)).collect();
        assert_eq!(plans.len(), 20);
        for w in plans.windows(2) {
            let (a, b) = (&w[0], &w[1]);
            assert!(b.rating > a.rating);
            assert!(b.timeout_secs > a.timeout_secs);
            assert!(b.move_share >= a.move_share);
            // Each step up raises at least one of: share of moves, strictness of the checker.
            assert!(
                b.move_share > a.move_share || b.check.map_or(1000, |c| c.window) < a.check.map_or(1000, |c| c.window),
                "level {} adds nothing over {}",
                b.level,
                a.level
            );
        }
        assert_eq!(plan(5).model, "haiku");
        assert_eq!(plan(30).model, "haiku");
        assert_eq!(plan(35).model, "sonnet");
        assert_eq!(plan(65).model, "sonnet");
        assert_eq!(plan(70).model, "opus");
        assert_eq!(plan(5).effort, "low");
        assert_eq!(plan(50).effort, "medium");
        assert_eq!(plan(85).effort, "medium");
        assert_eq!(plan(90).effort, "high");
        assert!((plan(5).move_share - 0.25).abs() < 1e-6);
        assert_eq!(plan(30).move_share, 1.0);
    }

    #[test]
    fn shortlist_is_a_subset_and_sized_by_level() {
        let pos = Chess::default();
        let legal: Vec<Move> = pos.legal_moves().into_iter().collect();
        assert_eq!(legal.len(), 20);
        let low = allowed_moves(&legal, &plan(5), 7);
        assert_eq!(low.len(), 5);
        assert!(low.iter().all(|m| legal.contains(m)));
        let mid = allowed_moves(&legal, &plan(20), 7);
        assert_eq!(mid.len(), 14);
        assert_eq!(allowed_moves(&legal, &plan(30), 7), legal);
        // Different seeds give different shortlists (almost always).
        let other = allowed_moves(&legal, &plan(5), 12345);
        assert!(low != other || allowed_moves(&legal, &plan(5), 999) != low);
        // Never fewer than 3 moves.
        assert_eq!(allowed_moves(&legal[..4], &plan(5), 1).len(), 3);
    }

    #[test]
    fn personality_ids_round_trip() {
        for p in Personality::ALL {
            assert_eq!(Personality::from_id(p.id()), p);
        }
        assert_eq!(Personality::from_id("nonsense"), Personality::Balanced);
    }
}
