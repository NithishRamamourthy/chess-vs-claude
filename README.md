# Chess vs Claude

A Windows desktop chess game, written in Rust, where you play against Claude.
Claude's moves, hints, chat answers and game reviews all come from the **Claude Code CLI**
(`claude -p`), so it runs on your Claude subscription with no API key.

There is also a web page version for your phone or browser, which needs a Claude account:
**[play it here](https://claude.ai/artifact/4ReqT35RyudV23oZSSAjKa)**

| Folder | What it is |
|---|---|
| `src/`, `assets/` | The Windows app |
| `builds/` | The built Windows app, ready to unzip and run |
| `web/` | The web page version ([its own README](web/README.md)) |

The rest of this page is about the Windows app.

## Requirements

- Windows 10 or 11 (64-bit)
- [Claude Code](https://code.claude.com) installed and logged in. Check that this works in a
  terminal before you start:

  ```
  claude -p "say hi"
  ```

## Run it

1. Download [`chess-vs-claude-windows.zip`](https://github.com/hawk0x/chess-vs-claude/raw/main/builds/chess-vs-claude-windows.zip)
   (version 0.7.0, about 6 MB). The file on the Releases page is an older build without the 3D
   board, game history and move checker.
2. Unzip it and double-click `chess-vs-claude.exe`. Nothing is installed.

Windows SmartScreen may warn you because the file
isn't signed: click **More info → Run anyway**.

## What's in the game

**Board**
- Move by clicking a piece and then a square, or by dragging it. Legal moves show as dots.
- Last move, check and the selected piece are highlighted, and moves are animated.
- Captured pieces and the material lead are shown next to each player.
- Seven board colour themes, a light or dark window, and coordinates on the board.
- **3D board**: drag the board to turn or tilt it, scroll to zoom, and drag a piece to move it. The
  compass in the corner shows which way each side is. Drag it to turn the board, or click it to
  face your side again. Untick *3D board* under the board for the flat one.
- **Flip** turns the board around (or press F).
- **Show all moves**: draws every possible move as an arc, gold for White and blue for Black, with
  a red ring on captures. Switch each side on or off in New game or under the board at any time.
  Point at a piece to see only its moves, with the names of the openings they lead to. The side that
  isn't to move is shown as if it were its turn (and hidden while the other king is in check).

**Playing**
- **New game…**: play White, Black or a random side, and pick the difficulty (5 to 100),
  Claude's style and a time control.
- **Time controls**: no clock, 3+2, 5+3, 10, 10+5, 15+10, 30 or 60 minutes. By default only your
  clock runs, because Claude can take a minute or more per move at high levels. Tick
  *Claude's clock runs too* for a fair clock.
- **Undo** takes back your last move and Claude's reply (Ctrl+Z). **Resign** ends the game.
- The game is saved as you play and picked up again the next time you open the app
  (without its clock).

**Claude's help**
- **Hint**: Claude suggests a move for you, draws an arrow on the board and explains why.
- **Chat** tab: ask Claude anything about the position mid-game.
- **Review** tab: Claude points out your best moves and your mistakes, with a better move for
  each mistake. Press **Show** to jump to that position.
- **Evaluation bar**: shows who's ahead, from Claude's own read of the position after each of its
  moves and each hint. It's Claude's estimate, not a chess engine's.

**Claude's style** (chosen in New game; it changes both its moves and its comments)
- *Balanced*: sound, all-round chess.
- *Aggressive*: attacking moves, open lines toward your king, sacrifices for an attack.
- *Defensive*: safe moves, a well-protected king, trades when ahead.
- *Trash-talking rival*: plays to win, with playful trash talk in its comments (never rude).
- *Friendly mentor*: clear, classical chess, and comments that explain its ideas.

**Games and stats**
- **Replay**: step through any game with ⏮ ◀ ▶ ⏭ under the board, the arrow keys, Home/End,
  or by clicking a move in the move list.
- **History** tab: every game you play is saved by itself, with each move you and Claude made and
  what Claude said. Press **Replay** to step through a finished game, or **Continue** to carry on
  with an unfinished one (without its clock). You can also copy games as PGN or delete them.
- **Play from here**: step back to any position in a game and press this under the board to play on
  from it. After a review, **Retry** next to a mistake puts you just before that move. It becomes a
  separate game, so the original stays in History. Second tries don't count in your stats.
- **Claude remembers your games**: when it picks a move, Claude sees the results, openings and
  reviewed mistakes of your last 8 games. In Chat it sees every move of the last 5. Turn this off
  in Settings.
- **Save PGN / Open PGN / Paste PGN / Copy PGN / Copy FEN**. You can also drop a `.pgn` file onto
  the window. Saved games go to `Documents\Chess vs Claude`.
- **Edit position…**: set up any position (or paste a FEN), choose who moves and which side you
  play, then **Play this position** against Claude.
- **Stats** tab: your wins, losses and draws at each difficulty level, kept between runs.
- **Opening names** from the lichess opening list, shown above the move list.
- **Sounds** for moves, captures, check, the end of the game and Claude's answers.

## Difficulty levels

Difficulty runs from 5 to 100 in steps of 5. Going up gives Claude a
stronger model and deeper thinking at the higher levels, longer analysis
instructions, and (below 30) a wider choice of moves. From level 30 a **move checker** also looks
2 to 6 turns ahead and rules out moves that lose too much, so Claude doesn't leave pieces hanging.
The higher the level, the further it looks and the less it lets through. Claude picks from the rest.

| Levels | Band | Model (Auto) | Thinking | Other |
|---|---|---|---|---|
| 5–25 | Beginner | Haiku | low | Claude may only pick from a random part of the legal moves: 25% at level 5, then 40%, 55%, 70% and 85% at 25. Told to play on instinct. |
| 30 | Club player | Haiku | low | Told to check for hanging pieces and one-move tactics. |
| 35–50 | Club player | Sonnet 5.6 | low, medium at 50 | Same instructions. |
| 55–65 | Strong club player | Sonnet 5.6 | medium | Told to compare 2–3 candidate moves and calculate forcing lines. |
| 70–75 | Strong club player | Opus 5.6 | medium | Same instructions. |
| 80–100 | Master | Opus 5.6 | medium, high from 90 | Told to play at full strength and calculate deeply. |

Thinking is Claude Code's effort level, passed as `CLAUDE_CODE_EFFORT_LEVEL`. Sonnet 5.6 and Opus 5.6
need Claude Code 2.1.354 or later (`claude update`). With an older version the game falls back to the
newest Sonnet or Opus that version knows. Claude
is also asked to aim for a rating of about 400 + 24 × level (520 at level 5, 1600 at level 50,
2800 at level 100). That's a target in the prompt, not a measured strength.

In **Settings** you can override the model for Claude's moves (Auto, CLI default, Haiku, Sonnet 5.6
or Opus 5.6) and pick the model for hints, chat and reviews (Auto uses Sonnet 5.6).

## How Claude picks a move

On Claude's turn the game runs `claude -p --model <model>` in the background, with Claude's tools and
your connected services switched off (`--tools "" --strict-mcp-config`), and sends the prompt on stdin: the moves so far, the FEN and an ASCII board, the moves it may play, the level and
style instructions, a summary of your recent games, and a request to end with `MOVE:`, `EVAL:` and `COMMENT:` lines.

From level 30 up, the list of moves comes from the move checker (`src/checker.rs`), best first, with
a score and the likely continuation for each. Hints use it too.

The reply is checked with the `shakmaty` rules engine. If the move isn't legal (or isn't on the
allowed list), Claude is told so and asked again, up to 3 times. After that, the
checker's best move (or a random allowed one below level 30) is played so the game can go on, and the game shows a note saying so. Each call times out
after 4 to 9 minutes, depending on the level.

The game finds `claude.exe` or `claude.cmd` on your PATH. It also looks in
`%USERPROFILE%\.local\bin` and `%APPDATA%\npm`.

The full rules are supported: castling, en passant, promotion (with a piece picker), check,
checkmate, stalemate, insufficient material, the 50-move rule, threefold repetition and losing
on time.

## Keyboard

← → step through moves · Home / End · F flip board · Ctrl+Z undo · Ctrl+N new game · Esc deselect

## Where things are kept

- Settings and stats: `%APPDATA%\ChessVsClaude\settings.txt`
- Your game history: `%APPDATA%\ChessVsClaude\games`, one PGN file per game
- The game in progress: `%APPDATA%\ChessVsClaude\last-game.pgn`
- Games you save with **Save PGN**: `Documents\Chess vs Claude`

## Build from source

On Windows, with [Rust](https://rustup.rs) installed:

```
cargo build --release
```

The exe ends up in `target\release\chess-vs-claude.exe`.

To cross-compile from Linux:

```
rustup target add x86_64-pc-windows-gnu
sudo apt install gcc-mingw-w64-x86-64
cargo build --release --target x86_64-pc-windows-gnu
```

Run the tests with `cargo test`.

## Credits

- The rules of chess come from [shakmaty](https://crates.io/crates/shakmaty) (GPL-3.0-or-later), and
  the window from [egui](https://github.com/emilk/egui) (MIT or Apache-2.0).
- The pieces are drawn with the DejaVu Sans font (`assets/DejaVuSans.ttf`), which is free to
  redistribute under the Bitstream Vera / DejaVu license (`assets/DEJAVU-LICENSE.txt`).
- Opening names come from the lichess
  [chess-openings](https://github.com/lichess-org/chess-openings) list, released into the public
  domain (CC0). See `assets/OPENINGS-LICENSE.txt`.
- The other libraries in the app and their licences are in [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt).
- The web page's pieces and rules have [credits of their own](web/README.md#credits).

This is a personal project, not made by or affiliated with Anthropic. Claude is Anthropic's.

## Licence

Copyright (C) 2026 Nithish Ramamourthy

Chess vs Claude is free software under the [GNU General Public License](LICENSE), version 3 or, at
your option, any later version (GPL-3.0-or-later). It comes with no warranty. The font, the opening
names and the other parts listed under Credits keep their own licences.
