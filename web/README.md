# Chess vs Claude: web page version

Play it here: https://claude.ai/artifact/4ReqT35RyudV23oZSSAjKa

The Windows desktop app is in the main folder of this repo.

The same game as the Windows app, as a single web page that runs inside Claude
(the Claude app on Android or iOS, or claude.ai in a browser). Claude's moves,
hints, chat and review go through the page's own "ask Claude" capability, so
they use your Claude subscription. No API key and no PC needed.

## Files

- `index.html`: the finished page (what is published).
- `template.html`: the page source, with placeholders for the bundled data.
- `build/build.js`: puts `chess.cjs`, `pieces.json` and `openings.json` into
  `template.html` and writes `index.html`. Run `node web/build/build.js`.
  Edit `template.html`, never `index.html`, then publish the new `index.html` to the Claude page.
- `build/gen-data.js`: regenerates `openings.json` (from `assets/openings.tsv` in the main folder)
  and `pieces.json`.

## Saved games

Games are saved to each player's own Claude account through the page's database, move by move. The
History tab replays them, and **Play from here** starts a new game from any position.

## 3D board

On by default, with a **3D board** button under the board to switch to the flat one. Drag to turn,
scroll or pinch to zoom, and use the compass to turn it or go back to your side. It uses three.js
r128, loaded from cdnjs (or jsDelivr) the first time it's needed. If that fails, the flat board is used.

## Show all moves

The White and Black switches (in New game and under the board) draw every possible move as an arc.
Point at or tap a piece to see only its moves, with the names of the openings they lead to.

## How difficulty maps to Claude

| Levels | Claude model | Thinking | Other |
|---|---|---|---|
| 5-25 | quick model | none | picks from 25% to 85% of the legal moves, chosen at random each turn |
| 30-45 | Sonnet 5.6 | low effort | |
| 50-65 | Sonnet 5.6 | medium effort | |
| 70-85 | Opus 5.6 | medium effort | |
| 90-100 | Opus 5.6 | high effort | |

From level 30 a move checker (`moveChecker` in `template.html`) looks 2 to 6 turns ahead and rules
out moves that lose too much. Claude picks from the rest. `src/checker.rs` is the same idea in the
Windows app, so change both when you tune the levels.

Every level also changes the target rating in the prompt (400 + 24 x level Elo)
and the playing instructions for its band (Beginner, Club, Strong club, Master).

## Credits

- Rules: chess.js 1.4.0 (BSD 2-Clause, see `build/CHESSJS-LICENSE.txt`).
- Pieces: Colin M.L. Burnett's set (GPL-2.0-or-later), as packaged by lichess chessground.
- Opening names: lichess chess-openings (CC0).
