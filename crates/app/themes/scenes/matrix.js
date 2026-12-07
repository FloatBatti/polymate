// Matrix: green code rain. Every column carries two falling drops; a drop's
// head is near white, its trail fades through phosphor green, and the glyphs
// under it flicker as it passes. Far columns (every third one) fall slower
// and dimmer, for depth. Written for float-ai-ui.
const CODE = '0123456789ABCDEFXYZ:.=+-*<>|';
const HEAD = '#e4ffe9', NEAR = '#00ff41', FAR = '#12a83f';
const DROPS = 2;

// Each column's drops, worked out once per grid size: a frame then only
// moves the heads, instead of hashing every cell's column again.
let grid;
const columns = (cols, rows) => {
  if (grid?.cols !== cols || grid.rows !== rows) {
    const list = [];
    for (let x = 0; x < cols; x++) {
      const far = x % 3 === 1;
      for (let k = 0; k < DROPS; k++) {
        const speed = (far ? 6 : 10) + hash(x, k, 1) * (far ? 6 : 14);
        const trail = 8 + Math.floor(hash(x, k, 2) * (far ? 10 : 20));
        const span = rows + trail + rows * (.2 + hash(x, k, 3) * .9);
        list.push({ speed, trail, span, offset: hash(x, k, 4) * span, far });
      }
    }
    grid = { cols, rows, list };
  }
  return grid.list;
};

SCENES['matrix'] = {
  cell: (x, y, cols, rows, t) => {
    const list = columns(cols, rows);
    let behind = Infinity, drop;
    for (let k = 0; k < DROPS; k++) {
      const d = list[x * DROPS + k], b = ((t * d.speed + d.offset) % d.span) - y;
      if (b >= 0 && b < d.trail && b < behind) {
        behind = b;
        drop = d;
      }
    }
    if (!drop) return;
    const head = behind < 1;
    const flick = Math.floor(t * (head ? 14 : 3) + hash(x, y, 5) * 8);
    const ch = CODE[Math.floor(hash(x, y, flick) * CODE.length)];
    if (head) return { ch, fg: drop.far ? NEAR : HEAD, a: drop.far ? .75 : 1 };
    const fade = 1 - behind / drop.trail;
    return { ch, fg: drop.far ? FAR : NEAR, a: (drop.far ? .45 : .9) * fade + .08 };
  },
};
