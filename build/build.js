// Assembles index.html from template.html and the data files.
const fs = require('fs'), path = require('path');
const dir = __dirname, root = path.join(dir, '..');
let html = fs.readFileSync(path.join(root, 'template.html'), 'utf8');
const lib = fs.readFileSync(path.join(dir, 'chess.cjs'), 'utf8').replace(/\/\/# sourceMappingURL=.*$/m, '');
const safe = s => s.replace(/<\//g, '<\\/').replace(/<!--/g, '<\\!--');
html = html.replace('/*CHESSJS*/', () => safe(lib))
  .replace('/*PIECES*/', () => fs.readFileSync(path.join(dir, 'pieces.json'), 'utf8'))
  .replace('/*OPENINGS*/', () => fs.readFileSync(path.join(dir, 'openings.json'), 'utf8').replace(/</g, '\\u003c'));
fs.writeFileSync(path.join(root, 'index.html'), html);
console.log('index.html', html.length, 'bytes');
