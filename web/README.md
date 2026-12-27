# Chess vs Claude: Claude page version

Play it here: https://claude.ai/artifact/4ReqT35RyudV23oZSSAjKa

The Windows desktop app is in its own repo, chess-vs-claude.

The same game as the Windows app, as a single web page that runs inside Claude
(the Claude app on Android or iOS, or claude.ai in a browser). Claude's moves,
hints, chat and review go through the page's own "ask Claude" capability, so
they use your Claude subscription. No API key and no PC needed.

## Files

- `index.html`: the finished page (what is published).
- `template.html`: the page source, with placeholders for the bundled data.
- `build/build.js`: puts `chess.cjs`, `pieces.json` and `openings.json` into
  `template.html` and writes `index.html`. Run `node build/build.js`.
- `build/gen-data.js`: regenerates `openings.json` (from the lichess `openings.tsv`, which is in the chess-vs-claude repo under `assets/`)
  and `pieces.json`.

## How difficulty maps to Claude

| Levels | Claude model tier | Thinking | Other |
|---|---|---|---|
| 5-25 | quick | none | picks from 25% to 85% of the legal moves, chosen at random each turn |
| 30-45 | default | low effort | |
| 50-65 | default | medium effort | |
| 70-85 | most capable | medium effort | |
| 90-100 | most capable | high effort | |

Every level also changes the target rating in the prompt (400 + 24 x level Elo)
and the playing instructions for its band (Beginner, Club, Strong club, Master).

## Credits

- Rules: chess.js 1.4.0 (BSD 2-Clause, see `build/CHESSJS-LICENSE.txt`).
- Pieces: Colin M.L. Burnett's set, as packaged by lichess chessground.
- Opening names: lichess chess-openings (CC0).
