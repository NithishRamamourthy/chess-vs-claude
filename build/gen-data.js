// Builds openings.json (position key -> "ECO|Name") and pieces.json from local sources.
const fs = require('fs');
const { Chess } = require('./chess.cjs');
const tsv = fs.readFileSync(process.argv[2], 'utf8').split('\n').slice(1);
const map = {};
let bad = 0;
for (const line of tsv) {
  const [eco, name, pgn] = line.split('\t');
  if (!pgn) continue;
  const c = new Chess();
  try {
    for (const t of pgn.trim().split(/\s+/)) { if (/^\d+\.$/.test(t)) continue; c.move(t); }
  } catch (e) { bad++; continue; }
  map[c.fen().split(' ').slice(0, 4).join(' ')] = eco + '|' + name;
}
fs.writeFileSync('openings.json', JSON.stringify(map));
console.log('openings', Object.keys(map).length, 'bad', bad);
const css = fs.readFileSync(process.argv[3], 'utf8');
const pieces = {};
const re = /piece\.(\w+)\.(white|black)\s*\{\s*background-image:\s*url\('data:image\/svg\+xml;base64,([^']+)'\)/g;
const letter = { pawn: 'p', knight: 'n', bishop: 'b', rook: 'r', queen: 'q', king: 'k' };
let m;
while ((m = re.exec(css))) pieces[(m[2] === 'white' ? 'w' : 'b') + letter[m[1]]] = 'data:image/svg+xml;base64,' + m[3];
fs.writeFileSync('pieces.json', JSON.stringify(pieces));
console.log('pieces', Object.keys(pieces).join(' '));
