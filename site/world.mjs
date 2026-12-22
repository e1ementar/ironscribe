// The tabletop behind the page: an open book with a harbour town standing on it.
// createWorld(canvas) returns { ready, stage, go, branch, theme, roll, unroll }. app.js owns scrolling and text.
import * as T from "./vendor/three.min.js";

const { PI, sin, cos, abs, min, max, hypot, exp, floor } = Math;
const clamp = (v, a = 0, b = 1) => min(b, max(a, v));
const mix = (a, b, t) => a + (b - a) * t;
const ease = (t) => t * t * (3 - 2 * t);

let seed = 7;
const rnd = (a = 1, b = 0) => {
  seed = (seed * 16807) % 2147483647;
  return b + ((a - b) * seed) / 2147483647;
};

// Each material has a night colour and a dawn colour.
const PALETTE = {
  stone: ["#6b727e", "#f6f0e8"],
  stoneDark: ["#444b57", "#ddd2c6"],
  wood: ["#6d4a30", "#c79c6b"],
  beam: ["#33241a", "#c8963a"],
  plaster: ["#b39c78", "#fffaf2"],
  roofRed: ["#8a3f2c", "#e0ac40"],
  roofBlue: ["#47545f", "#8fbfe0"],
  leaf: ["#2d5047", "#f3cfc4"],
  leafLight: ["#3d6354", "#fbe8dc"],
  iron: ["#3a3f49", "#e2bd5c"],
  cloth: ["#b23a2e", "#e0604f"],
  leather: ["#4a2620", "#f4eee8"],
  pages: ["#c9b086", "#fbf3dd"],
  wax: ["#e6d3ac", "#fff8ea"],
  dark: ["#07080b", "#77708f"],
  bone: ["#e9dcc0", "#ffffff"],
};

const HEROES = [
  ["#c0483a", "fighter"],
  ["#5f8f5a", "rogue"],
  ["#d9b25a", "cleric"],
  ["#5a7fc0", "wizard"],
];

/* ---------- terrain ---------- */

const pageY = (x) => 0.9 * (1 - exp(-abs(x) * 1.1)) - 0.045 * abs(x);
const wobble = (x, z) =>
  sin(x * 1.3 + z * 0.7) * 0.5 + sin(x * 0.6 - z * 1.7 + 2) * 0.35 + sin(x * 2.9 + z * 2.3) * 0.15;
const bump = (x, z, cx, cz, r) => exp(-((x - cx) ** 2 + (z - cz) ** 2) / (r * r));
const mask = (x, z) => 1 - hypot((abs(x) - 5.1) / 4.6, z / 6.1) + wobble(x, z) * 0.09;
const landY = (x, z) => {
  const m = clamp((mask(x, z) + 0.04) * 3.2);
  const hills =
    bump(x, z, 5.9, -1.9, 2.3) * 1.7 +
    bump(x, z, -7.4, -4.2, 2) * 0.9 +
    bump(x, z, 7.6, 3.4, 1.6) * 0.5 +
    wobble(x * 1.6, z * 1.6) * 0.06;
  return pageY(x) - 0.3 + ease(m) * (0.5 + hills);
};

const TOWER = [5.9, landY(5.9, -1.9) - 0.1, -1.9];
const ATTIC_Y = TOWER[1] + 4.02;
const ROUTE = [[-5.6, 4.3], [-4.6, 4.3], [-3.8, 3.8], [-3.68, 1.4], [-3.3, 0.2], [-3.0, -0.8], [-1.9, -0.6], [2, -0.6], [3.6, 0.3], [6.8, 0.35]];
const routeDistance = (x, z) => {
  let best = 9;
  for (let i = 1; i < ROUTE.length; i++) {
    const [ax, az] = ROUTE[i - 1];
    const [bx, bz] = ROUTE[i];
    const t = clamp(((x - ax) * (bx - ax) + (z - az) * (bz - az)) / ((bx - ax) ** 2 + (bz - az) ** 2));
    best = min(best, hypot(x - mix(ax, bx, t), z - mix(az, bz, t)));
  }
  return best;
};

/* ---------- modelling kit: primitives merged into one mesh per material ---------- */

const UNIT = {
  box: new T.BoxGeometry(1, 1, 1).translate(0, 0.5, 0).toNonIndexed(),
  ico: new T.IcosahedronGeometry(1, 0),
};
const cyl = (top, seg) => new T.CylinderGeometry(top, 1, 1, seg).translate(0, 0.5, 0).toNonIndexed();
const cached = {};
const euler = new T.Euler();
const quat = new T.Quaternion();
const UP = new T.Vector3(0, 1, 0);

class Kit {
  constructor() {
    this.buckets = {};
    this.stack = [new T.Matrix4()];
  }
  at(x, y, z, ry, build, s = 1) {
    const m = new T.Matrix4().compose(new T.Vector3(x, y, z), quat.setFromAxisAngle(UP, ry), new T.Vector3(s, s, s));
    this.stack.push(this.stack.at(-1).clone().multiply(m));
    build();
    this.stack.pop();
    return this;
  }
  add(mat, geo, pos, scale = [1, 1, 1], rot = [0, 0, 0]) {
    const m = new T.Matrix4()
      .compose(new T.Vector3(...pos), quat.setFromEuler(euler.set(...rot)), new T.Vector3(...scale))
      .premultiply(this.stack.at(-1));
    const bucket = (this.buckets[mat] ??= { p: [], c: [] });
    const src = geo.attributes.position;
    const shade = rnd(1.1, 0.84);
    const v = new T.Vector3();
    const flip = m.determinant() < 0;
    for (let i = 0; i < src.count; i++) {
      v.fromBufferAttribute(src, flip && i % 3 ? i + (i % 3 === 1 ? 1 : -1) : i).applyMatrix4(m);
      bucket.p.push(v.x, v.y, v.z);
      bucket.c.push(shade, shade, shade);
    }
    return this;
  }
  box(mat, w, h, d, x = 0, y = 0, z = 0, rx = 0, ry = 0, rz = 0) {
    return this.add(mat, UNIT.box, [x, y, z], [w, h, d], [rx, ry, rz]);
  }
  tube(mat, r, h, x = 0, y = 0, z = 0, { top = 1, seg = 8, rot } = {}) {
    return this.add(mat, (cached[`${top}/${seg}`] ??= cyl(top, seg)), [x, y, z], [r, h, r], rot);
  }
  rock(mat, r, x, y, z, sy = 1) {
    return this.add(mat, UNIT.ico, [x, y, z], [r, r * sy, r], [rnd(3), rnd(3), 0]);
  }
  build(materials) {
    const group = new T.Group();
    for (const [name, { p, c }] of Object.entries(this.buckets)) {
      const g = new T.BufferGeometry();
      g.setAttribute("position", new T.Float32BufferAttribute(p, 3));
      g.setAttribute("color", new T.Float32BufferAttribute(c, 3));
      g.computeVertexNormals();
      const mesh = new T.Mesh(g, materials[name]);
      mesh.castShadow = name !== "window";
      mesh.receiveShadow = name !== "window";
      group.add(mesh);
    }
    return group;
  }
}

const extrude = (shape, depth) => {
  const g = new T.ExtrudeGeometry(shape, { depth, bevelEnabled: false, curveSegments: 7 }).translate(0, 0, -depth / 2);
  return g.index ? g.toNonIndexed() : g;
};
const outline = (points) => {
  const s = new T.Shape();
  points.forEach(([x, y], i) => (i ? s.lineTo(x, y) : s.moveTo(x, y)));
  return s;
};
const pointedArch = (w, h) => {
  const p = new T.Path();
  p.moveTo(-w / 2, 0);
  p.lineTo(-w / 2, h * 0.5);
  p.quadraticCurveTo(-w / 2, h * 0.85, 0, h);
  p.quadraticCurveTo(w / 2, h * 0.85, w / 2, h * 0.5);
  p.lineTo(w / 2, 0);
  p.closePath();
  return p;
};

/* ---------- buildings ---------- */

// Gable roof made of overlapping rows, ridge along x.
function roof(k, mat, w, d, rise, y) {
  const slope = Math.atan2(rise, d / 2);
  const len = hypot(rise, d / 2);
  const rows = max(3, Math.round(len / 0.3));
  for (const side of [1, -1]) {
    for (let i = 0; i < rows; i++) {
      const t = (i + 0.5) / rows;
      const cols = max(2, Math.round(w / 0.62));
      for (let c = 0; c < cols; c++) {
        k.box(
          mat, w / cols + 0.02, 0.07, (len / rows) * 1.35,
          (c + 0.5) * (w / cols) - w / 2, y + rise * (1 - t) + 0.02, side * (d / 2) * t * 1.06,
          side * slope + side * 0.1, 0, rnd(0.03, -0.03),
        );
      }
    }
  }
  k.box("beam", w + 0.1, 0.1, 0.12, 0, y + rise + 0.02, 0);
}

function gable(k, mat, d, rise, x, y) {
  k.add(mat, extrude(outline([[-d / 2, 0], [d / 2, 0], [0, rise]]), 0.08), [x, y, 0], [1, 1, 1], [0, PI / 2, 0]);
}

function windowAt(k, x, y, z, w, h, ry = 0) {
  k.at(x, y, z, ry, () => {
    k.box("beam", w + 0.1, h + 0.1, 0.05, 0, -0.05, 0);
    k.box("window", w, h, 0.08, 0, 0, 0);
    k.box("beam", 0.03, h, 0.1, 0, 0, 0);
    k.box("beam", w, 0.03, 0.1, 0, h / 2, 0);
  });
}

function house(k, { w = 1.2, d = 1, h = 1.1, rise = 0.8, roofMat = "roofRed", chimney = true, door = true }) {
  const low = h * 0.45;
  const W = w * 1.08;
  const D = d * 1.08;
  k.box("stone", w, low + 0.8, d, 0, -0.8, 0);
  k.box("plaster", W, h - low, D, 0, low, 0);
  k.box("beam", W + 0.05, 0.08, D + 0.05, 0, low - 0.02, 0);
  k.box("beam", W + 0.05, 0.08, D + 0.05, 0, h - 0.06, 0);
  for (const sx of [-1, 1]) {
    for (const sz of [-1, 1]) k.box("beam", 0.09, h - low, 0.09, (sx * W) / 2, low, (sz * D) / 2);
    k.box("beam", 0.06, (h - low) * 1.25, 0.05, sx * W * 0.38, low, D / 2 + 0.01, 0, 0, sx * 0.5);
    gable(k, "plaster", D, rise, (sx * W) / 2 - sx * 0.05, h);
    windowAt(k, (sx * W) / 2, low + 0.16, 0, 0.24, 0.26, (sx * PI) / 2);
  }
  const n = max(1, Math.round(w / 0.8));
  for (let i = 0; i < n; i++) windowAt(k, ((i + 0.5) / n - 0.5) * w * 0.8, low + 0.14, D / 2 + 0.01, 0.24, 0.28);
  if (door) {
    k.box("beam", 0.36, low + 0.02, 0.06, w * 0.2, 0, d / 2 + 0.01);
    k.box("wood", 0.28, low - 0.04, 0.08, w * 0.2, 0, d / 2 + 0.02);
  }
  roof(k, roofMat, W + 0.24, D + 0.3, rise, h);
  if (chimney) {
    k.box("stoneDark", 0.24, rise + 0.35, 0.24, -w * 0.28, h, -d * 0.18);
    k.box("stone", 0.32, 0.08, 0.32, -w * 0.28, h + rise + 0.32, -d * 0.18);
  }
}

function crenels(k, r, y, n) {
  k.tube("stoneDark", r * 1.18, 0.16, 0, y, 0, { seg: n });
  for (let i = 0; i < n; i++) {
    const a = ((i + 0.5) / n) * PI * 2;
    k.box("stone", 0.2, 0.26, 0.16, sin(a) * r * 1.06, y + 0.16, cos(a) * r * 1.06, 0, a, 0);
  }
}

function tree(k, x, z, s) {
  k.at(x, landY(x, z) - 0.05, z, rnd(6), () => {
    k.tube("beam", 0.07, 0.4, 0, 0, 0, { seg: 5 });
    for (let i = 0; i < 3; i++) {
      k.tube(i % 2 ? "leafLight" : "leaf", 0.42 - i * 0.1, 0.52, 0, 0.28 + i * 0.3, 0, { top: 0.02, seg: 7, rot: [rnd(0.1, -0.1), rnd(3), 0] });
    }
  }, s);
}

function torch(k, x, y, z) {
  k.box("beam", 0.05, 0.4, 0.05, x, y, z);
  k.tube("iron", 0.08, 0.1, x, y + 0.36, z, { top: 1.3, seg: 6 });
}

function town(k) {
  // The Broken Oar
  k.at(-5.7, landY(-5.7, 2.2) - 0.02, 2.2, 0.12, () => {
    k.box("stoneDark", 3, 0.5, 2.4, 0, -0.42, 0.1);
    house(k, { w: 2.3, d: 1.7, h: 1.6, rise: 1.25, door: false });
    k.at(-1.25, 0, 0.35, PI / 2, () => house(k, { w: 1.5, d: 1.1, h: 1.15, rise: 0.8, chimney: false, door: false }));
    k.box("beam", 0.56, 0.78, 0.08, 0.35, 0.02, 0.88);
    k.box("window", 0.4, 0.66, 0.1, 0.35, 0.02, 0.89);
    k.box("wood", 1.1, 0.07, 0.6, 0.35, 0.9, 1.12, 0.35, 0, 0);
    for (const sx of [-1, 1]) k.box("beam", 0.07, 0.9, 0.07, 0.35 + sx * 0.48, 0.05, 1.34);
    // sign with the broken oar
    k.box("iron", 0.06, 0.06, 0.8, 1.2, 1.5, 1.2);
    k.box("wood", 0.07, 0.62, 0.72, 1.2, 0.82, 1.32);
    k.box("bone", 0.1, 0.44, 0.06, 1.2, 0.9, 1.2, 0.7, 0, 0);
    k.box("bone", 0.1, 0.24, 0.16, 1.2, 1.16, 1.5, 0.7, 0, 0);
    for (const [x, z] of [[-0.6, 1.12], [-0.98, 1.2]]) {
      k.tube("wood", 0.17, 0.36, x, 0.05, z, { top: 0.9 });
      k.tube("iron", 0.178, 0.05, x, 0.18, z);
    }
  });

  // Dock and boats on the river
  k.box("wood", 1.9, 0.07, 0.5, -1.35, 0.62, 3.4);
  for (const x of [-2, -1.3, -0.6]) for (const z of [3.2, 3.6]) k.tube("beam", 0.05, 0.9, x, 0.1, z, { seg: 5 });
  for (const [x, z, ry] of [[-0.3, 4.4, 1.3], [0.35, 2.3, 1.8]]) {
    k.at(x, 0.46, z, ry, () => {
      k.add("wood", extrude(outline([[-0.62, 0.22], [0.62, 0.22], [0.42, 0], [-0.42, 0]]), 0.36), [0, 0, 0]);
      k.box("beam", 0.94, 0.02, 0.24, 0, 0.215, 0);
      k.box("cloth", 0.2, 0.12, 0.2, -0.2, 0.2, 0);
    });
  }

  // City wall with the west arch
  const wallZ = -2.1;
  for (let x = -8.7; x < -1.6; x += 0.62) {
    if (abs(x + 3.05) < 0.8 || abs(x + 6.75) < 0.55) continue;
    const y = landY(x, wallZ);
    k.box("stone", 0.64, 2.1, 0.46, x, y - 0.6, wallZ);
    k.box("stoneDark", 0.3, 0.24, 0.5, x, y + 1.5, wallZ);
  }
  k.at(-3.05, landY(-3.05, wallZ) - 0.1, wallZ, 0, () => {
    const s = outline([[-0.85, 0], [0.85, 0], [0.85, 2.5], [-0.85, 2.5]]);
    s.holes.push(pointedArch(1, 1.75));
    k.add("stone", extrude(s, 0.62), [0, 0, 0]);
    for (const sx of [-1, 1]) {
      k.at(sx * 1.08, 0, 0, 0, () => {
        k.tube("stoneDark", 0.6, 0.6, 0, -0.4, 0, { seg: 8 });
        k.tube("stone", 0.52, 2.95, 0, 0, 0, { top: 0.92, seg: 8 });
        crenels(k, 0.52, 2.9, 8);
        windowAt(k, 0, 1.9, 0.5, 0.12, 0.36);
      });
      k.box("cloth", 0.34, 0.95, 0.03, sx * 1.08, 0.75, 0.56, 0.04);
      torch(k, sx * 0.66, 0.85, 0.42);
    }
    for (let i = -2; i <= 2; i++) k.box("stoneDark", 0.24, 0.26, 0.66, i * 0.36, 2.5, 0);
    k.rock("iron", 0.17, 0, 2.08, 0.32);
  });

  // The dark passage under the wall
  k.at(-6.75, landY(-6.75, wallZ) - 0.12, wallZ + 0.1, 0, () => {
    const s = outline([[-1, 0], [1, 0], [0.86, 1.7], [0.3, 2.1], [-0.5, 2], [-0.95, 1.5]]);
    s.holes.push(pointedArch(1.05, 1.4));
    k.add("stoneDark", extrude(s, 0.9), [0, 0, 0]);
    k.box("dark", 1.2, 1.5, 0.1, 0, 0, -0.42);
    for (let i = 0; i < 9; i++) k.rock("stoneDark", rnd(0.32, 0.16), (i % 2 ? 1 : -1) * rnd(1.25, 0.8), rnd(0.25), rnd(0.8, 0.3));
    for (const x of [-0.72, 0.72]) torch(k, x, 0.75, 0.52);
    k.box("wood", 0.36, 0.34, 0.36, 1.45, 0.08, 0.72, 0, 0.5, 0);
    k.box("wood", 0.3, 0.28, 0.3, 1.9, 0.08, 0.85, 0, 0.2, 0);
  });

  // Bridge over the gutter of the book
  const deck = [];
  for (let i = 0; i <= 12; i++) {
    const x = mix(-2.2, 2.2, i / 12);
    deck.push([x, 0.92 + cos((x / 2.2) * (PI / 2)) * 0.52]);
  }
  const side = outline([[-2.2, 0], ...deck, [2.2, 0]]);
  const hole = new T.Path();
  hole.moveTo(-0.95, 0.02);
  hole.quadraticCurveTo(-0.85, 1.1, 0, 1.14);
  hole.quadraticCurveTo(0.85, 1.1, 0.95, 0.02);
  hole.closePath();
  side.holes.push(hole);
  k.add("stone", extrude(side, 1.05), [0, 0, -0.6]);
  for (let i = 0; i < 12; i++) {
    const [x, y] = deck[i];
    const [x2, y2] = deck[i + 1];
    for (const z of [-0.6 - 0.5, -0.6 + 0.5]) {
      k.box("stoneDark", 0.38, 0.22, 0.12, (x + x2) / 2, (y + y2) / 2 - 0.02, z, 0, 0, Math.atan2(y2 - y, x2 - x));
    }
  }
  for (const x of [-1.9, 1.9]) for (const z of [-1.14, -0.06]) {
    k.box("stone", 0.24, 0.75, 0.24, x, 0.85, z);
    k.tube("iron", 0.1, 0.12, x, 1.6, z, { top: 1.4, seg: 6 });
  }

  // The Crooked Key: a leaning tower with an attic
  k.at(...TOWER, 0, () => {
    k.tube("stoneDark", 1.35, 0.8, 0, -0.5, 0, { top: 0.88, seg: 9 });
    k.box("stone", 1.7, 1.25, 1.7, 0, 0.2, 0, 0, 0.05, 0.02);
    k.box("beam", 1.96, 0.1, 1.96, 0.02, 1.42, 0, 0, 0.05, 0);
    k.box("plaster", 1.84, 1.05, 1.84, 0.04, 1.5, 0, 0, -0.06, -0.035);
    k.box("beam", 2.1, 0.1, 2.1, 0.08, 2.5, 0, 0, -0.06, 0);
    k.box("plaster", 1.98, 1.0, 1.98, 0.1, 2.58, 0, 0, 0.03, 0.03);
    for (const y of [1.55, 2.62]) for (const s of [-1, 1]) {
      k.box("beam", 0.08, 1.1, 0.05, s * 0.66 + 0.07, y - 0.05, 0.96, 0, 0, s * 0.45);
      k.box("beam", 0.05, 1.1, 0.08, 1.02, y - 0.05, s * 0.6, s * 0.45, 0, 0);
    }
    windowAt(k, 0.05, 0.75, 0.86, 0.26, 0.4);
    windowAt(k, 0.05, 1.85, 0.95, 0.3, 0.4);
    windowAt(k, 0.1, 2.92, 1.01, 0.34, 0.4);
    windowAt(k, 0.98, 1.85, 0, 0.3, 0.4, PI / 2);
    windowAt(k, -0.88, 1.85, 0, 0.3, 0.4, -PI / 2);
    windowAt(k, 1.1, 2.92, 0, 0.3, 0.4, PI / 2);
    k.box("beam", 0.5, 0.75, 0.06, -0.45, 0.12, 0.87);
    // attic floor and its low walls
    k.box("beam", 2.95, 0.12, 2.95, 0.1, 3.58, 0);
    k.box("wood", 2.8, 0.32, 2.8, 0.1, 3.7, 0);
    for (const s of [-1, 1]) {
      k.box("plaster", 2.95, 0.34, 0.1, 0.1, 3.86, s * 1.42);
      k.box("plaster", 0.1, 0.34, 2.95, 0.1 + s * 1.42, 3.86, 0);
      for (const q of [-1, 1]) k.box("beam", 0.15, 0.5, 0.15, 0.1 + s * 1.42, 3.72, q * 1.42);
    }
    // giant key over the door
    k.box("iron", 0.06, 0.06, 0.6, 0.5, 1.5, 1.2);
    k.box("iron", 0.09, 0.62, 0.05, 0.5, 0.86, 1.42, 0, 0, 0.2);
    k.box("iron", 0.26, 0.08, 0.05, 0.6, 0.9, 1.42, 0, 0, 0.2);
  });

  // Filler houses
  const roofs = ["roofRed", "roofBlue", "roofRed", "roofBlue"];
  const plots = [
    [-8.5, 1.5, 0.5], [-8.0, 3.7, 0.35], [-2.45, 2.15, -0.35],
    [-5.2, -4.0, 0.1], [-7.6, -4.3, -0.2], [-3.1, -4.3, 0.3], [3.3, 3.6, 0.4], [5.0, 2.6, 0.1],
    [6.8, 2.6, -0.3], [8.4, 0.7, -0.5], [3.0, -2.7, 0.4], [4.0, -4.6, -0.1], [8.2, -3.8, 0.35], [6.4, 4.6, 0.2],
  ];
  plots.forEach(([x, z, ry], i) => {
    k.at(x, landY(x, z), z, ry, () =>
      house(k, { w: rnd(1.35, 0.95), d: rnd(1.05, 0.8), h: rnd(1.35, 0.9), rise: rnd(0.95, 0.65), roofMat: roofs[i % 4] }), 0.92);
  });

  for (let i = 0, placed = 0; i < 900 && placed < 62; i++) {
    const x = rnd(9.8, 1.2) * (i % 2 ? 1 : -1);
    const z = rnd(5.8, -5.8);
    if (mask(x, z) < 0.07 || routeDistance(x, z) < 0.85) continue;
    if (hypot(x - TOWER[0], z - TOWER[2]) < 2 || (abs(z - wallZ) < 0.75 && x < -1.6)) continue;
    if ((abs(x) < 4 && z > -0.5 && z < 3.4) || (x < -2.2 && z > -1.9 && z < 0.9)) continue;
    if (x > -7.6 && x < -3.6 && z > 3.2) continue; // keep the square in front of the tavern open
    if (hypot(x + 6.75, z + 0.4) < 1.7 || hypot(x + 5.4, z - 3) < 2.5) continue;
    if (hypot(x - DIE[0], z - DIE[1]) < 1.5 || (z > 4.6 && x > DIE[0] && x < 0)) continue;
    if (plots.some(([px, pz]) => hypot(x - px, z - pz) < 1.15)) continue;
    tree(k, x, z, rnd(1.15, 0.65));
    placed++;
  }
  for (let i = 0; i < 46; i++) {
    const x = (i % 2 ? 1 : -1) * rnd(1.75, 1.15);
    const z = rnd(5.4, -5.4);
    if (abs(z + 0.6) > 0.8 && !(x < 0 && abs(z - 3.4) < 0.5)) k.rock("stoneDark", rnd(0.24, 0.1), x, landY(x, z) + 0.02, z, 0.7);
  }
}

// Tabletop figures. Facing +z.
function figure(k, colour, kind) {
  k.tube("iron", 0.17, 0.05, 0, 0, 0, { seg: 10 });
  k.tube(colour, 0.135, 0.3, 0, 0.05, 0, { top: 0.45, seg: 7 });
  k.rock("bone", 0.085, 0, 0.42, 0);
  if (kind === "fighter") {
    k.tube("iron", 0.1, 0.09, 0, 0.44, 0, { top: 0.4, seg: 7 });
    k.box("iron", 0.03, 0.44, 0.03, 0.17, 0.14, 0.05);
    k.tube(colour, 0.12, 0.035, -0.15, 0.24, 0.08, { seg: 8, rot: [PI / 2, 0, 0] });
  } else if (kind === "rogue") {
    k.tube(colour, 0.12, 0.2, 0, 0.37, -0.02, { top: 0.05, seg: 7 });
    k.box("iron", 0.025, 0.2, 0.025, 0.15, 0.18, 0.1, 0.9);
  } else if (kind === "cleric") {
    k.tube("iron", 0.14, 0.02, 0, 0.55, 0, { seg: 10 });
    k.box("beam", 0.03, 0.3, 0.03, 0.17, 0.12, 0.05);
    k.rock("iron", 0.065, 0.17, 0.44, 0.05);
  } else if (kind === "wizard") {
    k.tube(colour, 0.17, 0.03, 0, 0.46, 0, { seg: 9 });
    k.tube(colour, 0.095, 0.27, 0, 0.48, 0, { top: 0.05, seg: 7, rot: [-0.12, 0, 0.1] });
    k.box("beam", 0.03, 0.52, 0.03, 0.18, 0.04, 0.04);
    k.rock("window", 0.05, 0.18, 0.6, 0.04);
  } else if (kind === "guard") {
    k.tube("iron", 0.1, 0.1, 0, 0.44, 0, { top: 0.3, seg: 7 });
    k.box("beam", 0.03, 0.72, 0.03, 0.17, 0.02, 0.05);
    k.tube("iron", 0.045, 0.13, 0.17, 0.74, 0.05, { top: 0.05, seg: 4 });
  } else if (kind === "warden") {
    k.tube(colour, 0.14, 0.3, 0, 0.36, 0, { top: 0.05, seg: 7 });
    k.box("dark", 0.09, 0.09, 0.04, 0, 0.4, 0.09);
    k.box("beam", 0.035, 0.7, 0.035, -0.19, 0.02, 0.05);
    k.rock("cloth", 0.07, -0.19, 0.76, 0.05);
  }
}

/* ---------- textures drawn at runtime ---------- */

const canvasTexture = (w, h, draw) => {
  const c = document.createElement("canvas");
  c.width = w;
  c.height = h;
  draw(c.getContext("2d"), w, h);
  const t = new T.CanvasTexture(c);
  t.colorSpace = T.SRGBColorSpace;
  t.anisotropy = 8;
  return t;
};

const glowTexture = () =>
  canvasTexture(128, 128, (g) => {
    const r = g.createRadialGradient(64, 64, 0, 64, 64, 64);
    r.addColorStop(0, "rgba(255,255,255,1)");
    r.addColorStop(0.18, "rgba(255,255,255,.45)");
    r.addColorStop(0.5, "rgba(255,255,255,.1)");
    r.addColorStop(1, "rgba(255,255,255,0)");
    g.fillStyle = r;
    g.fillRect(0, 0, 128, 128);
  });

// Parchment with coastline rings, script and a compass, so the town reads as a map come alive.
const pageTexture = (story) =>
  canvasTexture(2048, 1396, (g, w, h) => {
    g.fillStyle = "#efdcb2";
    g.fillRect(0, 0, w, h);
    for (let i = 0; i < 260; i++) {
      g.fillStyle = `rgba(${rnd() > 0.5 ? "150,108,58" : "255,246,214"},${rnd(0.05)})`;
      g.beginPath();
      g.ellipse(rnd(w), rnd(h), rnd(170, 20), rnd(110, 20), rnd(3), 0, 7);
      g.fill();
    }
    const X = (x) => ((x + 11) / 22) * w;
    const Z = (z) => ((z + 7.5) / 15) * h;
    const ink = document.createElement("canvas");
    ink.width = w / 2;
    ink.height = h / 2;
    const ig = ink.getContext("2d");
    const px = ig.createImageData(ink.width, ink.height);
    for (let n = 0; n < ink.width * ink.height; n++) {
      const x = ((n % ink.width) / ink.width) * 22 - 11;
      if (abs(x) < 1) continue;
      const m = mask(x, (floor(n / ink.width) / ink.height) * 15 - 7.5);
      if (m > 0 || m < -0.2) continue;
      const line = max(1.6 - abs(m + 0.06) / 0.005, 1.6 - abs(m + 0.105) / 0.003, 1.6 - abs(m + 0.15) / 0.0022);
      if (line > 0) px.data.set([84, 52, 28, 165 * min(1, line)], n * 4);
    }
    ig.putImageData(px, 0, 0);
    g.drawImage(ink, 0, 0, w, h);
    g.strokeStyle = "rgba(94,48,26,.75)";
    for (const sx of [0, 1]) {
      const l = sx ? X(0.75) : X(-10.6);
      const r = sx ? X(10.6) : X(-0.75);
      g.lineWidth = 7;
      g.strokeRect(l, Z(-7.1), r - l, Z(7.1) - Z(-7.1));
      g.lineWidth = 2;
      g.strokeRect(l + 13, Z(-7.1) + 13, r - l - 26, Z(7.1) - Z(-7.1) - 26);
    }
    g.fillStyle = "rgba(62,38,24,.88)";
    g.font = "500 29px Alegreya, Georgia, serif";
    const words = story.split(/\s+/);
    let next = 0;
    const script = (x0, z0, len, rows) => {
      for (let r = 0; r < rows; r++) {
        let line = "";
        while (g.measureText(`${line} ${words[next % words.length]}`).width < len * (w / 22)) line += ` ${words[next++ % words.length]}`;
        g.fillText(line.trim(), X(x0), Z(z0) + r * 30);
      }
    };
    script(-9.95, -6.45, 3.4, 4);
    script(-10.1, 5.6, 3.2, 4);
    script(1.3, -6.5, 3, 3);
    script(7.0, 5.6, 3.1, 4);
    g.fillStyle = "#a5322b";
    g.fillRect(X(-10.25), Z(-6.45) - 24, 20, 112);
    g.save();
    g.translate(X(9.4), Z(-5.9));
    g.fillStyle = "rgba(120,40,28,.9)";
    for (let i = 0; i < 8; i++) {
      g.rotate(PI / 4);
      g.beginPath();
      g.moveTo(0, i % 2 ? -44 : -76);
      g.lineTo(9, -10);
      g.lineTo(-9, -10);
      g.fill();
    }
    g.lineWidth = 2;
    g.beginPath();
    g.arc(0, 0, 52, 0, 7);
    g.stroke();
    g.restore();
  });

const woodTexture = () => {
  const t = canvasTexture(1024, 1024, (g) => {
    for (let i = 0; i < 4; i++) {
      const x = i * 256;
      const l = rnd(27, 21);
      g.fillStyle = `hsl(${rnd(26, 20)} 34% ${l}%)`;
      g.fillRect(x, 0, 256, 1024);
      for (let n = 0; n < 130; n++) {
        const gx = x + rnd(256);
        const a = rnd(16, 4);
        g.strokeStyle = `hsla(${rnd(28, 16)},40%,${rnd() > 0.35 ? 10 : 42}%,${rnd(0.34, 0.06)})`;
        g.lineWidth = rnd(2.6, 0.5);
        g.beginPath();
        for (let y = 0; y <= 1024; y += 64) g.lineTo(clamp(gx + sin((y / 1024) * PI * 2) * a, x + 3, x + 253), y);
        g.stroke();
      }
      for (let n = 0; n < 3; n++) {
        const kx = x + rnd(200, 56);
        const ky = rnd(960, 60);
        for (let q = 6; q > 0; q--) {
          g.fillStyle = `rgba(14,7,4,${0.1 + (6 - q) * 0.045})`;
          g.beginPath();
          g.ellipse(kx, ky, q * 3.4, q * 6.5, 0, 0, 7);
          g.fill();
        }
      }
      g.fillStyle = "rgba(0,0,0,.72)";
      g.fillRect(x, 0, 5, 1024);
      g.fillStyle = "rgba(255,214,160,.1)";
      g.fillRect(x + 6, 0, 3, 1024);
      const cut = 180 + ((i * 397) % 760);
      g.fillStyle = "rgba(0,0,0,.6)";
      g.fillRect(x, cut, 256, 5);
      for (const cy of [cut - 26, cut + 30]) for (const cx of [x + 40, x + 216]) {
        g.fillStyle = "#0d0c0d";
        g.beginPath();
        g.arc(cx, cy, 7, 0, 7);
        g.fill();
        g.fillStyle = "rgba(255,255,255,.2)";
        g.fillRect(cx - 3, cy - 4, 4, 3);
      }
    }
  });
  t.wrapS = t.wrapT = 1000;
  t.repeat.set(9, 6);
  return t;
};

/* ---------- d20 ---------- */

const D20 = [20, 2, 14, 8, 17, 5, 11, 16, 3, 9, 13, 6, 18, 1, 12, 7, 15, 4, 10, 19];

function d20Texture(dawn) {
  return canvasTexture(1000, 800, (g) => {
    g.fillStyle = dawn ? "#fbf6ec" : "#3a404b";
    g.fillRect(0, 0, 1000, 800);
    g.textAlign = "center";
    g.textBaseline = "middle";
    D20.forEach((n, i) => {
      const x = (i % 5) * 200;
      const y = floor(i / 5) * 200;
      g.strokeStyle = dawn ? "#c8963a" : "#8d7440";
      g.lineWidth = 9;
      g.beginPath();
      g.moveTo(x + 100, y + 8);
      g.lineTo(x + 192, y + 168);
      g.lineTo(x + 8, y + 168);
      g.closePath();
      g.stroke();
      g.fillStyle = dawn ? "#b57f22" : "#f0cd82";
      g.font = "900 74px Alegreya, Georgia, serif";
      g.fillText(String(n), x + 100, y + 118);
      if (n === 6 || n === 9) g.fillRect(x + 84, y + 150, 32, 5);
    });
  });
}

function d20Geometry() {
  const g = new T.IcosahedronGeometry(1, 0);
  const uv = [];
  for (let i = 0; i < 20; i++) {
    const x = (i % 5) / 5;
    const y = 1 - floor(i / 5) / 4;
    uv.push(x + 0.1, y - 8 / 800, x + 8 / 1000, y - 168 / 800, x + 192 / 1000, y - 168 / 800);
  }
  g.setAttribute("uv", new T.Float32BufferAttribute(uv, 2));
  return g;
}

// Rotation that puts face `n` up, reading upright for a viewer on the +z side.
function d20Up(g, n) {
  const p = g.attributes.position;
  const i = D20.indexOf(n) * 3;
  const [a, b, c] = [0, 1, 2].map((j) => new T.Vector3().fromBufferAttribute(p, i + j));
  const centre = a.clone().add(b).add(c).divideScalar(3);
  const up = centre.clone().normalize();
  const top = a.clone().sub(centre).normalize();
  const m = new T.Matrix4().makeBasis(new T.Vector3().crossVectors(top.clone().negate(), up).negate().normalize(), up, top.clone().negate());
  return new T.Quaternion().setFromRotationMatrix(m).invert();
}

/* ---------- camera stops: target, azimuth, elevation, visible width, screen shift ---------- */

const SHOTS = {
  hero: { t: [0, 0.2, 0], az: 0.16, el: 0.5, w: 41, dx: 0.13 },
  tavern: { t: [-5.7, 1.3, 3.1], az: 0.16, el: 0.36, w: 13 },
  stakes: { t: [-4.9, 0.9, 4.1], az: 0.12, el: 0.6, w: 10.5 },
  fork: { t: [-3.9, 1.0, -1.3], az: 0.36, el: 0.74, w: 14 },
  bridge: { t: [-0.3, 1.2, -0.6], az: 0.3, el: 0.34, w: 10 },
  passage: { t: [-6.2, 0.9, -1.0], az: 0.62, el: 0.86, w: 10.5 },
  attic: { t: [TOWER[0] + 0.1, ATTIC_Y + 0.1, TOWER[2]], az: 0.3, el: 0.86, w: 8.4 },
  epilogue: { t: [0, 0.4, 0], az: -0.45, el: 0.4, w: 32 },
};

// Where Torin, Lyra, Bran and Elara stand at each stop.
const PARTY = {
  tavern: [[-5.75, 4.3], [-5.2, 4.65], [-6.3, 4.5], [-5.8, 4.85]],
  stakes: [[-5.75, 4.3], [-5.15, 4.15], [-6.3, 4.5], [-5.8, 4.85]],
  fork: [[-3.55, 0.3], [-3.2, -0.15], [-4.2, 0], [-4.45, 0.6]],
  bridge: [[-1.15, -0.72], [-0.65, -0.45], [-1.62, -0.45], [-2.15, -0.62]],
  passage: [[-5.95, -0.15], [-5.45, -0.45], [-6.25, -0.75], [-6.7, -0.15]],
  attic: [[6.05, -0.95], [6.8, -1.15], [5.4, -0.95], [4.84, -1.7]],
};
PARTY.hero = PARTY.tavern;
PARTY.epilogue = PARTY.attic;

// Waypoints between stops. They follow the road, clear of walls, barrels and people.
const OVER_BRIDGE = [[-2.4, -0.6], [-1.5, -0.45], [-0.3, -0.38], [0.7, -0.38], [1.4, -0.45], [2.4, -0.6], [3.6, 0.3]];
const PATHS = {
  "stakes>fork": [[-4.65, 4.3], [-3.95, 3.95], [-3.68, 3.4], [-3.68, 1.3]],
  "fork>bridge": [[-2.75, -0.6], [-2.2, -0.6]],
  "fork>passage": [[-4.7, -0.35]],
  "bridge>attic": OVER_BRIDGE.slice(2),
  "passage>attic": [[-4.7, -0.35], [-3.3, -0.4], ...OVER_BRIDGE],
};
const GAP = 0.62; // distance between heroes walking in file
const LEAP = 5; // the jump into the attic, counted as this much walking

const deckY = (x) => 0.92 + cos((clamp(x, -2.2, 2.2) / 2.2) * (PI / 2)) * 0.52;
const surfaceY = (x, z) => max(landY(x, z) + 0.02, abs(x) < 2.2 && abs(z + 0.6) < 0.5 ? deckY(x) : -9);
const restY = (x, z, stop) => (stop === "attic" || stop === "epilogue" ? ATTIC_Y : surfaceY(x, z));

// Position of hero n when the party is a fraction f of the way between two stops.
function heroAt(n, from, to, f) {
  const a = PARTY[from][n];
  const b = PARTY[to][n];
  if (f <= 0 || a === b) return { x: a[0], y: restY(...a, from), z: a[1], stop: from };
  const leap = to === "attic";
  const way = PATHS[`${from}>${to}`] ?? [b];
  const far = (p, q) => hypot(p[0] - q[0], p[1] - q[1]);
  const goal = (h) => (leap ? [mix(5.9, PARTY[to][h][0], 0.85), 0.35] : PARTY[to][h]);
  const road = way.slice(1).reduce((sum, q, i) => sum + far(q, way[i]), 0);
  const reach = (h) => far(PARTY[from][h], way[0]);
  // Whoever stands closest to the road leaves first, and all keep one pace.
  const order = [0, 1, 2, 3].sort((i, j) => reach(i) - reach(j));
  const start = (h) => order.indexOf(h) * GAP - reach(h);
  const length = (h) => reach(h) + road + far(way.at(-1), goal(h)) + (leap ? LEAP : 0);
  const first = min(...order.map(start));
  const span = max(...order.map((h) => start(h) - first + length(h)));
  const points = [a, ...way, goal(n)];
  const lengths = points.slice(1).map((q, i) => far(q, points[i]));
  const total = length(n);
  const walk = total - (leap ? LEAP : 0);
  const gone = ease(clamp(f * 1.3)) * span - (start(n) - first);
  if (gone <= 0) return { x: a[0], y: restY(...a, from), z: a[1], stop: from };
  if (gone >= total) return { x: b[0], y: restY(...b, to), z: b[1], stop: to };
  if (gone > walk) {
    // Up first, then across, so nobody goes through the attic floor.
    const u = (gone - walk) / LEAP;
    const [x0, z0] = points.at(-1);
    const across = ease(clamp((u - 0.4) / 0.6));
    const top = ATTIC_Y + 1.1;
    const y = u < 0.5 ? mix(surfaceY(x0, z0), top, ease(u / 0.5)) : mix(top, ATTIC_Y, ease((u - 0.5) / 0.5));
    return { x: mix(x0, b[0], across), y, z: mix(z0, b[1], across), heading: PI };
  }
  let i = 0;
  let left = gone;
  while (left > lengths[i] && i < lengths.length - 1) left -= lengths[i++];
  const [p, q] = [points[i], points[i + 1]];
  const x = mix(p[0], q[0], left / lengths[i]);
  const z = mix(p[1], q[1], left / lengths[i]);
  const hops = max(1, Math.round(walk / 0.8));
  return { x, y: surfaceY(x, z) + abs(sin((gone / walk) * PI * hops)) * 0.26, z, heading: Math.atan2(q[0] - p[0], q[1] - p[1]) };
}
const restHeading = (n, stop) =>
  stop === "bridge" ? PI / 2 : ["attic", "epilogue", "passage", "fork"].includes(stop) ? PI + 0.2 : 0.2 - n * 0.2;

const DIE = [-3.45, 5.1];
function dieAt(t) {
  const bounce = t < 0.45 ? mix(7, 0, (t / 0.45) ** 2) : t < 0.72 ? sin(((t - 0.45) / 0.27) * PI) * 1.05 : t < 0.88 ? sin(((t - 0.72) / 0.16) * PI) * 0.28 : 0;
  const slide = 1 - (1 - t) ** 2;
  return [mix(-0.6, DIE[0], slide), max(landY(...DIE), pageY(DIE[0])) + 0.74 + bounce, mix(6.7, DIE[1], slide)];
}

// Everyone who is not in the party.
function cast(k) {
  k.at(TOWER[0] + 0.1, ATTIC_Y, TOWER[2], 0, () => {
    k.box("stoneDark", 0.9, 0.3, 0.42, 0, 0, -0.98);
    k.box("cloth", 0.34, 0.32, 0.44, 0, 0.01, -0.98);
    for (const s of [-1, 1]) {
      k.tube("wax", 0.05, 0.2, s * 0.32, 0.3, -0.98, { seg: 6 });
      k.at(0.85 + s * 0.17, 0, -0.35 + (s + 1) * 0.12, -0.5, () => figure(k, "bone", "none"), 0.72);
    }
    k.at(0, 0, -0.5, 0, () => figure(k, "cloth", "warden"), 1.25);
    k.at(-0.8, 0, -0.55, 0.4, () => figure(k, "stoneDark", "rogue"));
  });
  const stand = (x, z, ry, colour, kind) => k.at(x, surfaceY(x, z), z, ry, () => figure(k, colour, kind), 1.08);
  stand(0.2, -0.83, -PI / 2, "stoneDark", "guard");
  stand(-6.95, -1.4, 0.1, "stoneDark", "guard");
  stand(-6.5, -1.3, -0.2, "wood", "rogue");
}

/* ---------- world ---------- */

export function createWorld(canvas, { calm = false, story = "Ironscribe" } = {}) {
  const renderer = new T.WebGLRenderer({ canvas, antialias: true, alpha: true, powerPreference: "high-performance" });
  renderer.debug.checkShaderErrors = false; // the check makes the page wait for the GPU
  renderer.toneMapping = T.ACESFilmicToneMapping;
  renderer.shadowMap.enabled = true;
  renderer.shadowMap.type = T.PCFShadowMap;
  renderer.shadowMap.autoUpdate = false; // redrawn only when something that casts a shadow moves

  const scene = new T.Scene();
  scene.fog = new T.Fog("#0b1017", 34, 78);
  const camera = new T.PerspectiveCamera(32, 1, 0.5, 160);

  const materials = {};
  for (const name of Object.keys(PALETTE)) {
    materials[name] =
      name === "iron"
        ? new T.MeshStandardMaterial({ vertexColors: true, flatShading: true, roughness: 0.45, metalness: 0.35 })
        : new T.MeshLambertMaterial({ vertexColors: true, flatShading: true });
  }
  materials.window = new T.MeshBasicMaterial({ vertexColors: true });
  HEROES.forEach(([c], i) => (materials[`hero${i}`] = new T.MeshLambertMaterial({ color: c, vertexColors: true, flatShading: true })));

  const static_ = new Kit();
  town(static_);
  scene.add(static_.build(materials));

  /* book */
  const book = new Kit();
  const stack = [];
  for (let i = 0; i <= 24; i++) stack.push([0.02 + (i / 24) * 10.98, pageY((i / 24) * 11) - 0.02]);
  for (const s of [-1, 1]) {
    book.add("pages", extrude(outline([[0, -1.3], ...stack, [11.15, -1.3]]), 15), [0, 0, 0], [s, 1, 1]);
    book.box("leather", 11.9, 0.22, 16.2, s * 5.98, -1.54, 0);
    for (const z of [-1, 1]) {
      book.box("iron", 1.7, 0.34, 1.7, s * 11.2, -1.6, z * 7.45);
      book.box("iron", 0.9, 0.4, 0.9, s * 11.6, -1.62, z * 7.85, 0, PI / 4, 0);
      book.rock("bone", 0.16, s * 11.2, -1.22, z * 7.9);
    }
    book.box("iron", 0.34, 0.36, 2.4, s * 11.86, -1.6, 0);
  }
  book.box("leather", 1.2, 0.3, 16.2, 0, -1.6, 0);
  // ribbon
  book.box("cloth", 0.4, 0.03, 1.7, 1.9, pageY(1.9) + 0.01, 6.78);
  book.box("cloth", 0.4, 2.15, 0.03, 1.9, pageY(1.9) - 2.13, 7.6, -0.03);
  scene.add(book.build(materials));

  const pageMat = new T.MeshLambertMaterial({ map: pageTexture(story) });
  const pageGeo = new T.PlaneGeometry(22, 15, 90, 1).rotateX(-PI / 2);
  const pp = pageGeo.attributes.position;
  for (let i = 0; i < pp.count; i++) pp.setY(i, pageY(pp.getX(i)));
  pageGeo.computeVertexNormals();
  const page = new T.Mesh(pageGeo, pageMat);
  page.receiveShadow = true;
  scene.add(page);

  const edges = [];
  for (let n = 1; n < 9; n++) for (const s of [-1, 1]) for (let i = 0; i < 24; i++) for (const q of [i, i + 1]) {
    const [x, y] = stack[q];
    edges.push(s * x, mix(y, -1.3, n / 9), 7.51);
  }
  const edgeGeo = new T.BufferGeometry().setAttribute("position", new T.Float32BufferAttribute(edges, 3));
  const edgeMat = new T.LineBasicMaterial({ transparent: true, opacity: 0.35 });
  scene.add(new T.LineSegments(edgeGeo, edgeMat));

  /* land, coloured per vertex for both themes */
  const NX = 150;
  const NZ = 96;
  const cells = [];
  for (let i = 0; i < NX; i++) for (let j = 0; j < NZ; j++) {
    const q = (a, b) => [mix(-10.6, 10.6, a / NX), mix(-6.8, 6.8, b / NZ)];
    const [A, B, C, D] = [q(i, j), q(i + 1, j), q(i + 1, j + 1), q(i, j + 1)];
    const cx = (A[0] + C[0]) / 2;
    const cz = (A[1] + C[1]) / 2;
    if (mask(cx, cz) > -0.12) cells.push([A, D, C], [A, C, B]);
  }
  const landPos = [];
  const night = [];
  const dawn = [];
  const cA = new T.Color();
  const cB = new T.Color();
  for (const tri of cells) {
    const ys = tri.map(([x, z]) => landY(x, z));
    const cx = (tri[0][0] + tri[1][0] + tri[2][0]) / 3;
    const cz = (tri[0][1] + tri[1][1] + tri[2][1]) / 3;
    const steep = max(...ys) - min(...ys);
    const road = routeDistance(cx, cz) + wobble(cx * 3, cz * 3) * 0.12;
    const m = mask(cx, cz);
    const j = rnd(1.12, 0.88);
    if (road < 0.42) { cA.set("#8b7c68"); cB.set("#fff3da"); }
    else if (steep > 0.17) { cA.set("#525a63"); cB.set("#e6dccf"); }
    else if (m < 0.05) { cA.set("#a08a62"); cB.set("#fbe7bd"); }
    else { cA.set(wobble(cx, cz) > 0.2 ? "#466450" : "#3b5747"); cB.set(wobble(cx, cz) > 0.2 ? "#dcebd0" : "#cfe3cb"); }
    tri.forEach(([x, z], n) => {
      landPos.push(x, ys[n], z);
      night.push(cA.r * j, cA.g * j, cA.b * j);
      dawn.push(cB.r * j, cB.g * j, cB.b * j);
    });
  }
  const landGeo = new T.BufferGeometry();
  landGeo.setAttribute("position", new T.Float32BufferAttribute(landPos, 3));
  landGeo.setAttribute("color", new T.Float32BufferAttribute(night.slice(), 3));
  landGeo.computeVertexNormals();
  const land = new T.Mesh(landGeo, new T.MeshLambertMaterial({ vertexColors: true, flatShading: true }));
  land.receiveShadow = true;
  land.castShadow = true;
  scene.add(land);

  /* river in the gutter, pouring off both ends of the book */
  const seaGeo = new T.PlaneGeometry(2.7, 15.2, 9, 44).rotateX(-PI / 2).toNonIndexed();
  const seaBase = seaGeo.attributes.position.array.slice();
  const seaMat = new T.MeshStandardMaterial({ flatShading: true, roughness: 0.25, metalness: 0.1, transparent: true, opacity: 0.94 });
  const sea = new T.Mesh(seaGeo, seaMat);
  sea.position.y = 0.52;
  sea.receiveShadow = true;
  scene.add(sea);
  const fallTex = canvasTexture(64, 256, (g) => {
    g.clearRect(0, 0, 64, 256);
    for (let i = 0; i < 46; i++) {
      g.fillStyle = `rgba(255,255,255,${rnd(0.75, 0.15)})`;
      g.fillRect(rnd(64), rnd(256), rnd(3, 1), rnd(90, 24));
    }
  });
  fallTex.wrapS = fallTex.wrapT = 1000;
  const fallMat = new T.MeshBasicMaterial({ map: fallTex, transparent: true, opacity: 0.5, side: T.DoubleSide, depthWrite: false });
  const fallBack = new T.MeshLambertMaterial({ side: T.DoubleSide, transparent: true, opacity: 0.85 });
  for (const [mat, off] of [[fallBack, 0], [fallMat, 0.03]]) {
    const g = new T.PlaneGeometry(2.3, 2.1, 6, 6);
    const p = g.attributes.position;
    for (let i = 0; i < p.count; i++) p.setZ(i, ((1.05 - p.getY(i)) / 2.1) ** 0.6 * 0.5 + off);
    const m = new T.Mesh(g, mat);
    m.position.set(0, -0.52, 7.58);
    scene.add(m);
  }

  /* attic roof lifts away for the last fight */
  const roofKit = new Kit();
  for (let r = 0; r < 6; r++) {
    const s0 = 1 - r / 6.4;
    for (let i = 0; i < 4; i++) {
      const a = (i * PI) / 2;
      const span = 3.3 * s0;
      const cols = max(1, Math.round(span / 0.6));
      for (let c = 0; c < cols; c++) {
        const u = ((c + 0.5) / cols - 0.5) * span;
        roofKit.at(0, r * 0.38, 0, a, () => roofKit.box("roofBlue", span / cols + 0.02, 0.62, 0.09, u, 0, 1.62 * s0, -0.62, 0, rnd(0.03, -0.03)));
      }
    }
    if (r < 5) roofKit.box("window", 2.8 * s0, 0.3, 2.8 * s0, 0, r * 0.38, 0);
  }
  roofKit.tube("iron", 0.05, 0.9, 0, 2.3, 0, { seg: 5 });
  roofKit.box("cloth", 0.5, 0.26, 0.03, 0.28, 2.85, 0);
  const atticRoof = roofKit.build(materials);
  atticRoof.position.set(TOWER[0] + 0.1, ATTIC_Y + 0.05, TOWER[2]);
  atticRoof.rotation.z = 0.04;
  scene.add(atticRoof);

  const attic = new Kit();
  cast(attic);
  scene.add(attic.build(materials));

  const chalk = [];
  const cx = TOWER[0] + 0.1;
  for (let i = 0; i <= 7; i++) {
    const o = -1.33 + i * 0.38;
    chalk.push(cx + o, 0, TOWER[2] - 1.33, cx + o, 0, TOWER[2] + 1.33, cx - 1.33, 0, TOWER[2] + o, cx + 1.33, 0, TOWER[2] + o);
  }
  const gridMat = new T.LineBasicMaterial({ transparent: true, opacity: 0, color: "#ffe2a4" });
  const grid = new T.LineSegments(new T.BufferGeometry().setAttribute("position", new T.Float32BufferAttribute(chalk, 3)), gridMat);
  grid.position.y = ATTIC_Y + 0.015;
  scene.add(grid);

  /* heroes */
  const party = HEROES.map(([, kind], i) => {
    const k = new Kit();
    figure(k, `hero${i}`, kind);
    const g = k.build(materials);
    g.scale.setScalar(1.12);
    scene.add(g);
    return g;
  });

  /* dice */
  const dieGeo = d20Geometry();
  const dieMat = new T.MeshStandardMaterial({ flatShading: true, roughness: 0.38, metalness: 0.25 });
  const die = new T.Mesh(dieGeo, dieMat);
  const tableDie = new T.Mesh(dieGeo, dieMat);
  die.castShadow = tableDie.castShadow = true;
  die.scale.setScalar(0.92);
  die.visible = false;
  tableDie.scale.setScalar(1.7);
  const lean = new T.Quaternion().setFromAxisAngle(new T.Vector3(1, 0, 0), 0.16);
  const landed = lean.clone().multiply(d20Up(dieGeo, 14));
  tableDie.quaternion.copy(new T.Quaternion().setFromAxisAngle(UP, -0.5).multiply(d20Up(dieGeo, 20)));
  scene.add(die);

  /* table, candles, ink: drops away at dawn */
  const tableKit = new Kit();
  const candles = [[-14.6, -5.2, 5.2, 0.95], [-16.6, -2.6, 3.2, 1.05], [-13.6, -8, 3.6, 0.85], [15.2, -7.2, 4.4, 1], [17.2, -5, 2.6, 1.1]];
  for (const [x, z, h, r] of candles) {
    tableKit.tube("wax", r * 1.55, 0.18, x, -1.74, z, { top: 0.8, seg: 16 });
    tableKit.tube("wax", r, h, x, -1.7, z, { top: 0.9, seg: 16 });
    for (let i = 0; i < 9; i++) {
      const a = (i + rnd(0.6)) * 0.7;
      const len = rnd(h * 0.62, 0.5);
      tableKit.tube("wax", 0.2, len, x + sin(a) * r * 0.86, h - 1.72 - len, z + cos(a) * r * 0.86, { top: 0.55, seg: 6 });
      tableKit.rock("wax", 0.2, x + sin(a) * r * 0.88, h - 1.72 - len, z + cos(a) * r * 0.88, 1.2);
    }
    tableKit.tube("dark", 0.06, 0.4, x, h - 1.72, z, { seg: 4 });
  }
  tableKit.at(16.2, -1.72, 1.2, 0.3, () => {
    tableKit.tube("iron", 1.15, 1.5, 0, 0, 0, { top: 0.86, seg: 6 });
    tableKit.tube("dark", 0.7, 0.06, 0, 1.62, 0, { seg: 8 });
    tableKit.tube("iron", 0.72, 0.5, 0, 1.3, 0, { seg: 8 });
    tableKit.box("bone", 0.1, 7.4, 0.1, 0.3, 1.2, 0, 0, 0, -0.42);
    for (let i = 0; i < 15; i++) {
      const y = 2.7 + i * 0.38;
      const len = 1.25 * sin(((i + 2.6) / 18) * PI);
      for (const s of [-1, 1]) tableKit.box("bone", 0.32, len, 0.05, 0.3 + y * 0.43 - 0.5, y, 0, 0, 0, -0.42 - s * 0.95);
    }
  });
  // Own copies of the materials, because the table fades in while the town is already lit.
  const props = {};
  for (const name of Object.keys(tableKit.buckets)) props[name] = materials[name].clone();
  const table = tableKit.build(props);
  const boards = new T.Mesh(new T.PlaneGeometry(190, 130).rotateX(-PI / 2), new T.MeshLambertMaterial({ map: woodTexture(), transparent: true }));
  boards.position.y = -1.73;
  boards.receiveShadow = true;
  table.add(boards);
  tableDie.position.set(15.4, -0.42, 6.4);
  table.add(tableDie);
  scene.add(table);

  /* lights */
  const hemi = new T.HemisphereLight("#6d8bb5", "#2a2018", 1);
  const sun = new T.DirectionalLight("#9fc0ea", 1);
  sun.castShadow = true;
  sun.shadow.mapSize.set(2048, 2048);
  Object.assign(sun.shadow.camera, { left: -17, right: 17, top: 14, bottom: -14, near: 1, far: 70 });
  sun.shadow.bias = -0.0006;
  sun.shadow.normalBias = 0.03;
  scene.add(hemi, sun);

  const glowTex = glowTexture();
  const flames = [];
  const flame = (parent, x, y, z, size, colour, light = 0, dist = 6) => {
    const mat = new T.SpriteMaterial({ map: glowTex, color: colour, blending: T.AdditiveBlending, depthWrite: false, transparent: true, fog: false });
    const sprite = new T.Sprite(mat);
    sprite.position.set(x, y, z);
    sprite.scale.setScalar(size);
    parent.add(sprite);
    const f = { mat, size, sprite, phase: rnd(9), light: null, power: light, onTable: parent === table };
    if (light) {
      f.light = new T.PointLight(colour, light, dist, 1.6);
      f.light.position.set(x, y + 0.2, z + 0.25);
      scene.add(f.light); // never inside a group that gets hidden: a changed light count recompiles every shader
    }
    flames.push(f);
  };
  const core = new T.MeshBasicMaterial({ color: "#fff0c0", transparent: true });
  const tongue = new T.IcosahedronGeometry(1, 3);
  const tp = tongue.attributes.position;
  for (let i = 0; i < tp.count; i++) {
    const y = tp.getY(i);
    const pinch = y > 0 ? (1 - y) ** 0.8 : 1;
    tp.setXYZ(i, tp.getX(i) * 0.2 * pinch, y > 0 ? y * 0.85 : y * 0.24, tp.getZ(i) * 0.2 * pinch);
  }
  for (const [x, z, h] of candles) {
    const c = new T.Mesh(tongue, core);
    c.position.set(x, h - 1.22, z);
    table.add(c);
    flame(table, x, h - 0.95, z, 8, "#ffa552", h > 4 ? 300 : 0, 44);
  }
  flame(scene, -5.1, landY(-5.7, 2.2) + 0.95, 3.75, 2.6, "#ffa347", 16, 7);
  flame(scene, -4.3, landY(-5.7, 2.2) + 1.2, 3.6, 1.1, "#ffc070");
  const archY = landY(-3.05, -2.1);
  flame(scene, -3.71, archY + 1.25, -1.6, 1.5, "#ff8c35", 9, 6);
  flame(scene, -2.39, archY + 1.25, -1.6, 1.5, "#ff8c35");
  const passY = landY(-6.75, -2.1);
  flame(scene, -7.47, passY + 1.1, -1.4, 1.5, "#ff7a2c", 10, 6);
  flame(scene, -6.03, passY + 1.1, -1.4, 1.5, "#ff7a2c");
  flame(scene, -1.9, 1.82, -0.06, 1.4, "#ff8c35", 10, 6);
  flame(scene, 1.9, 1.82, -0.06, 1.4, "#ff8c35");
  flame(scene, cx, ATTIC_Y + 0.75, TOWER[2] - 0.9, 2.4, "#ff6a3a", 9, 5);
  flame(scene, 2.4, 1.6, 3.2, 1.4, "#ffb45a");

  /* rain by night, drifting gold by day */
  const RAIN = 620;
  const rainPos = new Float32Array(RAIN * 6);
  for (let i = 0; i < RAIN; i++) {
    const x = rnd(10.6, -10.6);
    const z = rnd(7.2, -7.2);
    const y = rnd(10);
    rainPos.set([x, y, z, x + 0.05, y + 0.42, z], i * 6);
  }
  const rainGeo = new T.BufferGeometry().setAttribute("position", new T.BufferAttribute(rainPos, 3));
  const rainMat = new T.LineBasicMaterial({ color: "#a8c6e2", transparent: true, opacity: 0.3, depthWrite: false });
  const rain = new T.LineSegments(rainGeo, rainMat);
  rain.frustumCulled = false;
  scene.add(rain);

  const MOTES = 190;
  const motePos = new Float32Array(MOTES * 3);
  for (let i = 0; i < MOTES; i++) motePos.set([rnd(16, -16), rnd(11, -2), rnd(11, -11)], i * 3);
  const moteGeo = new T.BufferGeometry().setAttribute("position", new T.BufferAttribute(motePos, 3));
  const moteMat = new T.PointsMaterial({ map: glowTex, size: 0.34, transparent: true, depthWrite: false, blending: T.AdditiveBlending });
  const motes = new T.Points(moteGeo, moteMat);
  motes.frustumCulled = false;
  scene.add(motes);

  /* clouds */
  const puff = new T.IcosahedronGeometry(1, 2);
  const cloudMat = new T.MeshLambertMaterial({ color: "#f4f7ff", emissive: "#eab6c8", emissiveIntensity: 0.24 });
  const puffs = [];
  const cumulus = (x, y, z, s, n) => {
    for (let q = 0; q < n; q++) {
      const u = rnd(1, -1);
      const v = rnd(1, -1);
      const tall = (1 - u * u) * (1 - v * v * 0.6);
      puffs.push([x + u * 5.5 * s, y + tall * rnd(3, 0.4) * s, z + v * 3 * s, (0.7 + tall * rnd(1.4, 0.7)) * s]);
    }
  };
  for (let i = 0; i < 90; i++) {
    const r = 6 + 9.2 * Math.sqrt(i);
    cumulus(sin(i * 2.4) * r, -19 - rnd(3), cos(i * 2.4) * r - 12, 1.9 + r / 70, 9);
  }
  for (const [x, y, z, s] of [[6, -6, -22, 1.4], [24, -5, -15, 1.3], [38, -4, -28, 1.8], [-42, -3, -30, 1.9], [-8, -2, -44, 2], [22, -1, -50, 2.2]]) {
    cumulus(x, y, z, s, 15);
  }
  const clouds = new T.InstancedMesh(puff, cloudMat, puffs.length);
  const cm = new T.Matrix4();
  puffs.forEach(([x, y, z, s], i) => clouds.setMatrixAt(i, cm.makeScale(s * 1.12, s * 0.88, s).setPosition(x, y, z)));
  clouds.frustumCulled = false;
  scene.add(clouds);

  /* wings */
  const featherGeo = (() => {
    const p = [];
    const rib = [[0, 0.05], [0.1, 0.14], [0.5, 0.19], [0.82, 0.18], [0.94, 0.12], [1, 0]];
    for (let i = 1; i < rib.length; i++) {
      const [a, wa] = rib[i - 1];
      const [b, wb] = rib[i];
      const y = (t) => 0.05 * sin(t * PI) + 0.03;
      for (const s of [-1, 1]) {
        const v = [[0, y(a), a], [s * wa, 0, a], [s * wb, 0, b], [0, y(a), a], [s * wb, 0, b], [0, y(b), b]];
        (s > 0 ? v : v.reverse()).forEach((q) => p.push(...q));
      }
    }
    const g = new T.BufferGeometry().setAttribute("position", new T.Float32BufferAttribute(p, 3));
    g.computeVertexNormals();
    return g;
  })();
  const featherMat = new T.MeshLambertMaterial({ color: "#ffffff", emissive: "#ffe6c8", emissiveIntensity: 0.34, flatShading: true, side: T.DoubleSide });
  // count, length, width, layer, colour: from flight feathers down to the small coverts on top
  const ROWS = [[17, 8.4, 5.4, 0, "#c3d4f6"], [15, 5.9, 4.9, 1, "#e8eefc"], [14, 3.9, 4.2, 2, "#fff0cd"], [13, 2.3, 3.6, 3, "#ffd27d"]];
  const featherCount = ROWS.reduce((n, r) => n + r[0], 0);
  const wings = [-1, 1].map((s) => {
    const m = new T.InstancedMesh(featherGeo, featherMat, featherCount);
    m.position.set(s * 11, -1.4, -3.5);
    m.frustumCulled = false;
    let n = 0;
    for (const [count, , , , colour] of ROWS) for (let i = 0; i < count; i++) m.setColorAt(n++, new T.Color(colour));
    scene.add(m);
    return m;
  });
  const dir = new T.Vector3();
  const face = new T.Vector3();
  const across = new T.Vector3();
  function poseWings(open, flap) {
    wings.forEach((mesh, side) => {
      const s = side ? 1 : -1;
      let n = 0;
      for (const [count, length, width, layer] of ROWS) {
        for (let i = 0; i < count; i++) {
          const u = i / (count - 1);
          const reach = (0.2 + u ** 1.35 * (8.2 - layer * 0.5)) * mix(0.3, 1, open);
          const arch = (sin(u * 1.75) * 10.5 + u * 1.6) * mix(0.25, 1, open);
          // Feathers hang down at the shoulder and fan outward at the tip.
          const fan = mix(0.1, 0.16 + u ** 1.4 * 1.95, open) + flap * u * 0.1;
          dir.set(s * sin(fan), -cos(fan), 0.1).normalize();
          face.set(s * 0.12, 0.3, 1).addScaledVector(dir, -face.dot(dir)).normalize();
          across.crossVectors(face, dir).normalize();
          const len = length * (0.62 + 0.55 * sin(0.3 + u * 2.2)) * mix(0.35, 1, open);
          cm.makeBasis(across.multiplyScalar(width), face.multiplyScalar(2), dir.multiplyScalar(len));
          cm.setPosition(s * reach, arch + u * u * flap, layer * 0.28 - u * 1.4);
          mesh.setMatrixAt(n++, cm);
        }
      }
      mesh.instanceMatrix.needsUpdate = true;
    });
  }

  /* light shafts */
  const rayTex = canvasTexture(64, 256, (g) => {
    const v = g.createLinearGradient(0, 0, 0, 256);
    v.addColorStop(0, "rgba(255,255,255,.9)");
    v.addColorStop(1, "rgba(255,255,255,0)");
    g.fillStyle = v;
    g.fillRect(0, 0, 64, 256);
    g.globalCompositeOperation = "destination-in";
    const e = g.createLinearGradient(0, 0, 64, 0);
    e.addColorStop(0, "rgba(0,0,0,0)");
    e.addColorStop(0.5, "rgba(0,0,0,1)");
    e.addColorStop(1, "rgba(0,0,0,0)");
    g.fillStyle = e;
    g.fillRect(0, 0, 64, 256);
  });
  const rayMat = new T.MeshBasicMaterial({ map: rayTex, color: "#ffe6b0", transparent: true, blending: T.AdditiveBlending, depthWrite: false, side: T.DoubleSide, fog: false });
  const rays = new T.Group();
  for (let i = 0; i < 6; i++) {
    const m = new T.Mesh(new T.PlaneGeometry(rnd(3.4, 1.4), 30), rayMat);
    m.position.set(-9 + i * 3.6, 9, -7 + rnd(4));
    m.rotation.set(0.1, 0.2, 0.52);
    rays.add(m);
  }
  scene.add(rays);

  /* ---------- state ---------- */

  let branch = "bridge";
  const stops = () => ["hero", "tavern", "stakes", "fork", branch, "attic", "epilogue"];
  let goal = 0;
  let at = 0;
  let dawnGoal = 0;
  let dawnAt = 0;
  let painted = -1;
  let rolling = -1;
  // enter: 0 the book stands on the phone at x, y (pixels), 1 it fills the scene.
  // lit: how much of the world around the book has come out of the dark.
  const stage = { x: 0, y: 0, width: 300, enter: 1, lit: 1 };
  let enter = 1;
  let lit = 1;
  let staged = false;
  let quiet = false; // the page covers the world, so a few frames a second are enough
  let shadowsStale = true;
  let intro = calm ? 1 : 0;
  const pointer = { x: 0, y: 0, sx: 0, sy: 0 };

  const colours = Object.entries(PALETTE).map(([n, [a, b]]) => [materials[n], new T.Color(a), new T.Color(b)]);
  const pairs = {
    page: ["#f1e2c0", "#ffffff"], sea: ["#2f6672", "#a5dcf0"], fog: ["#0b1017", "#cfdcf0"], sky: ["#7f9cc8", "#d5e6ff"],
    ground: ["#4a3828", "#ffe3c8"], sun: ["#9fbfe8", "#ffdca6"], win: ["#ffb757", "#fff1c2"], edge: ["#6b4d2a", "#d9b873"], mote: ["#ff9d4a", "#ffd98a"],
  };
  for (const key of Object.keys(pairs)) pairs[key] = pairs[key].map((c) => new T.Color(c));
  const dieMaps = {};
  const dieMap = (d) => (dieMaps[d] ??= d20Texture(d));

  function paint(t) {
    for (const [m, a, b] of colours) m.color.lerpColors(a, b, t);
    pageMat.color.lerpColors(...pairs.page, t).multiplyScalar(1 + t * 0.35);
    seaMat.color.lerpColors(...pairs.sea, t);
    fallBack.color.copy(seaMat.color);
    scene.fog.color.lerpColors(...pairs.fog, t);
    hemi.color.lerpColors(...pairs.sky, t);
    hemi.groundColor.lerpColors(...pairs.ground, t);
    hemi.intensity = mix(1.35, 1.6, t);
    sun.color.lerpColors(...pairs.sun, t);
    sun.intensity = mix(2.1, 3.3, t);
    sun.position.set(mix(15, -16, t), mix(18, 17, t), mix(7, 11, t));
    materials.window.color.lerpColors(...pairs.win, t);
    edgeMat.color.lerpColors(...pairs.edge, t);
    moteMat.color.lerpColors(...pairs.mote, t);
    rainMat.opacity = 0.34 * (1 - t);
    rain.visible = t < 0.98 && !calm;
    wings.forEach((w) => (w.visible = t > 0.02));
    table.position.y = mix(0, -46, t * t);
    renderer.toneMappingExposure = mix(1.15, 0.92, t);
    dieMat.map = dieMap(t > 0.5);
    const c = landGeo.attributes.color;
    for (let i = 0; i < c.array.length; i++) c.array[i] = night[i] + (dawn[i] - night[i]) * t;
    c.needsUpdate = true;
    shadowsStale = true;
    painted = t;
  }

  let detail = 1; // lowered when the device cannot keep up
  let W = 0;
  let H = 0;
  let sized = 0;
  function resize() {
    const w = canvas.clientWidth;
    const h = canvas.clientHeight;
    if (w === W && h === H && detail === sized) return;
    sized = detail;
    W = w;
    H = h;
    renderer.setPixelRatio(min(window.devicePixelRatio || 1, 1.75) * detail);
    renderer.setSize(w, h, false);
    camera.aspect = w / h;
  }

  const shot = {};
  function frame(now, dt) {
    resize();
    const secs = now / 1000;
    const k = calm ? 1 : 1 - exp(-dt * 4.2);
    at += (goal - at) * k;
    dawnAt = calm ? dawnGoal : dawnAt + clamp(dawnGoal - dawnAt, -dt / 1.5, dt / 1.5);
    if (abs(dawnAt - painted) > 1e-4) paint(ease(dawnAt));
    intro = min(1, intro + dt / 2.6);

    const names = stops();
    const i = clamp(floor(at), 0, names.length - 1);
    const f = at - i;
    const from = names[i];
    const to = names[min(i + 1, names.length - 1)];
    const A = SHOTS[from];
    const B = SHOTS[to];
    const portrait = clamp((1.5 - camera.aspect) / 0.9);
    const L = (key, d = 0) => mix(A[key] ?? d, B[key] ?? d, f);
    [0, 1, 2].forEach((n) => (shot[n] = mix(A.t[n], B.t[n], f)));
    const open = 1 - (1 - intro) ** 3;
    pointer.sx += (pointer.x - pointer.sx) * k * 0.5;
    pointer.sy += (pointer.y - pointer.sy) * k * 0.5;
    const az = L("az") + pointer.sx * 0.07 + (calm ? 0 : sin(secs * 0.22) * 0.025) + (1 - open) * 0.7;
    const dawnHero = ease(dawnAt) * (1 - min(1, at)); // look along the book so the wings stand against the sky
    const el = L("el") - dawnHero * 0.2 + pointer.sy * 0.035 + (1 - open) * 0.25;
    enter += (stage.enter - enter) * k;
    // Ease in, but never lag on the way back, or the clouds and candles would cover the phone.
    lit = min(stage.lit, lit + (stage.lit - lit) * k);
    const onPhone = ((22 * W) / (1.7 * stage.width)) * mix(4, 1, open);
    const inWorld = (L("w") + dawnHero * 5) * mix(1, L("w") > 20 ? 0.8 : 0.62, portrait);
    const wide = onPhone ** (1 - enter) * inWorld ** enter;
    // Rise over the rooftops while travelling between two stops.
    const hop = i > 0 && i < 5 ? sin(f * PI) : 0;
    const dist = wide / (2 * Math.tan((camera.fov * PI) / 360) * camera.aspect) + hop * 2.6;
    const lift = el + hop * 0.22;
    // The book floats: gently at dawn and on the phone. Moving the camera keeps the shadows still.
    const bob = calm ? 0 : sin(secs * 1.1 + 0.6) * 0.14 * max(1 - enter, dawnAt);
    shot[1] -= bob;
    camera.position.set(shot[0] + sin(az) * cos(lift) * dist, shot[1] + sin(lift) * dist, shot[2] + cos(az) * cos(lift) * dist);
    camera.lookAt(shot[0], shot[1], shot[2]);
    scene.fog.near = dist + mix(14, 26, dawnAt);
    scene.fog.far = dist + mix(48, 95, dawnAt);
    const dx = mix(0.5 - stage.x / W, L("dx") * (1 - portrait), enter);
    const dy = mix(0.5 - stage.y / H, 0.07 * portrait, enter);
    camera.setViewOffset(W, H, W * dx, H * dy, W, H);

    /* party hops between stops */
    party.forEach((g, n) => {
      const h = heroAt(n, from, to, f);
      if (g.position.x !== h.x || g.position.y !== h.y || g.position.z !== h.z) shadowsStale = true;
      g.position.set(h.x, h.y, h.z);
      g.rotation.y = h.heading ?? restHeading(n, h.stop);
    });

    /* the attic opens */
    const lid = ease(clamp(at - 4.05, 0, 0.35) / 0.35) * (1 - ease(clamp(at - 5.3, 0, 0.6) / 0.6));
    if (atticRoof.position.y !== ATTIC_Y + 0.05 + lid * 7) shadowsStale = true;
    atticRoof.position.y = ATTIC_Y + 0.05 + lid * 7;
    atticRoof.rotation.y = lid * 1.4;
    atticRoof.visible = lid < 0.97;
    gridMat.opacity = lid * 0.55;

    /* the roll */
    if (rolling >= 0 && (rolling < 1 || !die.visible)) {
      shadowsStale = true;
      rolling = min(1, rolling + dt / 1.5);
      const t = rolling;
      die.position.set(...dieAt(t));
      const spin = (1 - t) ** 1.6;
      die.quaternion.setFromEuler(euler.set(spin * 9, spin * 7, spin * 11)).multiply(landed);
      die.visible = true;
    }

    /* ambience */
    if (!calm) {
      if (rain.visible) {
        for (let n = 0; n < RAIN; n++) {
          const o = n * 6;
          let y = rainPos[o + 1] - dt * 15;
          if (y < 0.3) y = 9 + (n % 10) * 0.12;
          rainPos[o + 1] = y;
          rainPos[o + 4] = y + 0.42;
        }
        rainGeo.attributes.position.needsUpdate = true;
      }
      for (let n = 0; n < MOTES; n++) {
        const o = n * 3;
        motePos[o] += sin(secs * 0.4 + n) * dt * 0.25;
        motePos[o + 1] += dt * (0.22 + (n % 5) * 0.06);
        if (motePos[o + 1] > 11) motePos[o + 1] = -2;
      }
      moteGeo.attributes.position.needsUpdate = true;
      const sp = seaGeo.attributes.position;
      for (let n = 0; n < sp.count; n++) {
        const x = seaBase[n * 3];
        const z = seaBase[n * 3 + 2];
        sp.array[n * 3 + 1] = sin(z * 2.1 - secs * 2.2 + x) * 0.04 + sin(x * 4 + secs * 1.4) * 0.025;
      }
      sp.needsUpdate = true;
      fallTex.offset.y = secs * 0.9;
      clouds.position.x = sin(secs * 0.05) * 3;
    }
    const t = ease(dawnAt);
    moteMat.opacity = mix(0.28, 0.85, t);
    if (t > 0.02) poseWings(ease(clamp(dawnAt * 1.5 - 0.5)), calm ? 0 : sin(secs * 1.1) * 0.9);
    table.visible = lit > 0.01 && t < 0.98;
    boards.material.opacity = core.opacity = lit;
    for (const name of Object.keys(props)) props[name].color.copy(materials[name].color).multiplyScalar(lit);
    clouds.visible = rays.visible = lit > 0.01 && t > 0.02;
    clouds.position.y = mix(-34, 0, ease(t) * ease(lit)) - bob;
    rayMat.opacity = 0.2 * t * lit;
    for (const fl of flames) {
      const flick = calm ? 1 : 0.86 + 0.1 * sin(secs * 9 + fl.phase) + 0.08 * sin(secs * 23 + fl.phase * 3);
      const on = fl.onTable ? lit * (1 - t) : 1;
      fl.mat.opacity = flick * mix(0.85, 0.3, t) * on;
      if (fl.light) fl.light.intensity = fl.power * flick * mix(1, 0.12, t) * on;
    }
    renderer.shadowMap.needsUpdate = shadowsStale;
    shadowsStale = false;
    renderer.render(scene, camera);
  }

  // Draw something with every material once, at a tiny size, before showing anything. Otherwise its
  // shader is prepared the first time it comes into view, in the middle of a scroll.
  async function warmUp() {
    const parts = [];
    scene.traverse((o) => o.material && parts.push(o));
    const groups = scene.children.filter((o) => !o.isLight);
    const before = [...new Set([...groups, ...parts])].map((o) => [o, o.visible, o.frustumCulled]);
    // Unlike setTimeout, a message lets the page respond without a 4 ms wait each time.
    const { port1, port2 } = new MessageChannel();
    const pause = () => new Promise((done) => ((port1.onmessage = done), port2.postMessage(0)));

    [false, true].forEach((d) => renderer.initTexture(dieMap(d)));
    dieMat.map = dieMap(false);
    before.forEach(([o]) => ((o.visible = true), (o.frustumCulled = false)));
    await renderer.compileAsync(scene, camera);
    renderer.setSize(32, 32, false);
    renderer.shadowMap.needsUpdate = true;
    renderer.render(scene, camera);
    await pause();
    parts.forEach((o) => (o.visible = false));
    for (const part of new Map(parts.map((o) => [o.material, o])).values()) {
      part.visible = true;
      renderer.render(scene, camera);
      part.visible = false;
      await pause();
    }
    port1.close();
    before.forEach(([o, visible, culled]) => ((o.visible = visible), (o.frustumCulled = culled)));
    shadowsStale = true;
    requestAnimationFrame(loop);
  }

  let last = 0;
  let slow = 0;
  let counted = 0;
  function loop(now) {
    requestAnimationFrame(loop);
    if (document.hidden || (quiet && now - last < 60)) return;
    const gap = now - last;
    last = now;
    frame(now, min(0.05, gap / 1000));
    // Too many late frames in a row: draw fewer pixels.
    if (quiet || gap > 250 || intro < 1) return;
    slow += gap > 21 ? 1 : 0;
    if (++counted === 50) {
      if (slow > 12 && detail > 0.6) detail *= 0.82;
      slow = counted = 0;
    }
  }
  window.addEventListener("pointermove", (e) => {
    if (calm) return;
    pointer.x = (e.clientX / window.innerWidth) * 2 - 1;
    pointer.y = (e.clientY / window.innerHeight) * 2 - 1;
  }, { passive: true });
  return {
    ready: warmUp(),
    stage: (next) => {
      Object.assign(stage, next);
      if (!staged) {
        enter = stage.enter;
        lit = stage.lit;
        staged = true;
      }
    },
    quiet: (q) => { quiet = q; },
    go: (p) => { goal = p; },
    branch: (b) => { branch = b; },
    theme: (dawnTheme, instant) => {
      dawnGoal = dawnTheme ? 1 : 0;
      if (instant) dawnAt = dawnGoal;
    },
    roll: () => { rolling = calm ? 1 : 0; },
    unroll: () => { rolling = -1; die.visible = false; shadowsStale = true; },
  };
}
