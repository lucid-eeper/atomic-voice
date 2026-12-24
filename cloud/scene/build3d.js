// "Inside the chain": a scroll-driven 3D scene for voice.lucideeper.com.
// A studio mic sends a raw voice wave through the app's six processing blocks
// (Denoise, Gate, EQ, De-ess, Compressor, Limiter). The blocks start as loose parts,
// lock together one by one as you scroll, and each one visibly cleans the wave.
import * as THREE from 'three';
import { RoomEnvironment } from 'three/addons/environments/RoomEnvironment.js';
import { EffectComposer } from 'three/addons/postprocessing/EffectComposer.js';
import { RenderPass } from 'three/addons/postprocessing/RenderPass.js';
import { UnrealBloomPass } from 'three/addons/postprocessing/UnrealBloomPass.js';
import { OutputPass } from 'three/addons/postprocessing/OutputPass.js';
import { Line2 } from 'three/addons/lines/Line2.js';
import { LineMaterial } from 'three/addons/lines/LineMaterial.js';
import { LineGeometry } from 'three/addons/lines/LineGeometry.js';

// Picked so that, after tone mapping, the canvas matches the page's #0b0c0e.
const BG = 0x030304;
const MONO = '"IBM Plex Mono", ui-monospace, monospace';
const MODULES = [
  { id: 'denoise', label: 'NOISE REMOVAL', head: '#ff9a1f', ink: '#1a1206' },
  { id: 'gate', label: 'GATE', head: '#3b414b', ink: '#e9e5dc' },
  { id: 'eq', label: 'EQUALISER', head: '#2ec4b6', ink: '#06201d' },
  { id: 'deess', label: 'DE-ESSER', head: '#3b414b', ink: '#e9e5dc' },
  { id: 'comp', label: 'COMPRESSOR', head: '#3b414b', ink: '#e9e5dc' },
  { id: 'limit', label: 'LIMITER', head: '#3b414b', ink: '#e9e5dc' },
];
const STEP_X = 1.75;
const X0 = -((MODULES.length - 1) * STEP_X) / 2;
const modX = (i) => X0 + i * STEP_X;
const MIC_X = -6.9;
const OUT_X = 6.85;
// Scroll timeline: intro, one slice per block, then the wide view.
const T_INTRO = 0.1;
const T_SLICE = 0.12;
const T_END = T_INTRO + T_SLICE * MODULES.length; // 0.82

const clamp01 = (v) => Math.min(1, Math.max(0, v));
const lerp = (a, b, t) => a + (b - a) * t;
const smooth = (a, b, v) => { const t = clamp01((v - a) / (b - a)); return t * t * (3 - 2 * t); };
const easeOut = (t) => 1 - Math.pow(1 - t, 3);
const easeOutBack = (t) => { const c = 1.25; const u = t - 1; return 1 + (c + 1) * u * u * u + c * u * u; };
function rng(seed) { let s = seed >>> 0; return () => ((s = (s * 1664525 + 1013904223) >>> 0) / 4294967296); }

// ---------- canvas textures ----------
function canvasTex(w, h, draw) {
  const c = document.createElement('canvas');
  c.width = w; c.height = h;
  draw(c.getContext('2d'), w, h);
  const t = new THREE.CanvasTexture(c);
  t.colorSpace = THREE.SRGBColorSpace;
  t.anisotropy = 8;
  return t;
}

function labelTex(m) {
  return canvasTex(512, 96, (g, w, h) => {
    g.fillStyle = m.head; g.fillRect(0, 0, w, h);
    g.fillStyle = m.ink; g.font = `500 44px ${MONO}`; g.textBaseline = 'middle';
    g.fillText(m.label, 26, h / 2 + 2);
    // The block's on switch, as in the app: an orange pill with a dark knob on the right.
    g.fillStyle = '#ff4a12'; g.fillRect(w - 112, 24, 88, h - 48);
    g.fillStyle = '#0b0c0e'; g.beginPath(); g.arc(w - 46, h / 2, 15, 0, Math.PI * 2); g.fill();
  });
}

// A line drawing of what each block does, shown on its glass.
function glyphTex(id) {
  return canvasTex(512, 512, (g, w, h) => {
    const pad = 70, L = pad, R = w - pad, T = pad, B = h - pad;
    g.strokeStyle = 'rgba(240,236,227,0.16)'; g.lineWidth = 2;
    g.strokeRect(L, T, R - L, B - T);
    g.beginPath(); g.moveTo(L, (T + B) / 2); g.lineTo(R, (T + B) / 2); g.stroke();
    g.strokeStyle = '#5ff0e2'; g.lineWidth = 9; g.lineJoin = 'round'; g.lineCap = 'round';
    g.shadowColor = '#2ec4b6'; g.shadowBlur = 22;
    const mid = (T + B) / 2;
    g.beginPath();
    const N = 160;
    for (let i = 0; i <= N; i++) {
      const u = i / N, x = L + u * (R - L);
      let y = mid;
      if (id === 'denoise') {
        const rough = u < 0.5 ? (Math.sin(u * 190) * 0.5 + Math.sin(u * 333) * 0.5) * 40 * (1 - u * 1.6) : 0;
        y = mid - Math.sin(u * Math.PI * 4) * 70 + rough;
      } else if (id === 'gate') {
        const open = smooth(0.25, 0.3, u) - smooth(0.7, 0.75, u);
        y = mid - open * Math.sin(u * 60) * 110;
      } else if (id === 'eq') {
        const cut = -150 * (1 - smooth(0.0, 0.22, u));
        const bell = 95 * Math.exp(-Math.pow((u - 0.6) / 0.11, 2));
        y = mid - (cut + bell) * 0.9;
      } else if (id === 'deess') {
        const dip = -120 * Math.exp(-Math.pow((u - 0.8) / 0.07, 2));
        y = mid - dip;
      } else if (id === 'comp') {
        const xin = u; const knee = 0.55;
        const out = xin < knee ? xin : knee + (xin - knee) * 0.3;
        y = B - out * (B - T) * 1.15;
      } else if (id === 'limit') {
        const out = Math.min(u, 0.62);
        y = B - out * (B - T) * 1.15;
      }
      if (i === 0) g.moveTo(x, y); else g.lineTo(x, y);
    }
    g.stroke();
    if (id === 'limit') {
      g.shadowBlur = 0; g.setLineDash([16, 14]); g.lineWidth = 4; g.strokeStyle = '#ff6a3a';
      const yc = B - 0.62 * (B - T) * 1.15;
      g.beginPath(); g.moveTo(L, yc); g.lineTo(R, yc); g.stroke();
    }
  });
}

function nodeTex(head, headInk, title, body) {
  return canvasTex(512, 260, (g, w, h) => {
    g.fillStyle = '#111317'; g.fillRect(0, 0, w, h);
    g.strokeStyle = '#3a3f48'; g.lineWidth = 6; g.strokeRect(3, 3, w - 6, h - 6);
    g.fillStyle = head; g.fillRect(0, 0, w, 70);
    g.fillStyle = headInk; g.font = `500 40px ${MONO}`; g.textBaseline = 'middle';
    g.fillText(title, 24, 37);
    g.fillStyle = '#e9e5dc'; g.font = `500 38px ${MONO}`; g.textAlign = 'center';
    g.fillText(body, w / 2, 140);
    g.fillStyle = '#2ec4b6'; g.fillRect(40, 205, w - 80, 16);
  });
}

function gridTex() {
  const t = canvasTex(1024, 512, (g, w, h) => {
    g.clearRect(0, 0, w, h);
    for (let y = 8; y < h; y += 16) {
      for (let x = 8; x < w; x += 16) {
        const dx = (x - w / 2) / (w / 2), dy = (y - h / 2) / (h / 2);
        const a = Math.max(0, 1 - Math.sqrt(dx * dx * 0.9 + dy * dy * 1.4)) * 0.55;
        g.fillStyle = `rgba(200,196,188,${a.toFixed(3)})`;
        g.fillRect(x - 1, y - 1, 2, 2);
      }
    }
  });
  return t;
}

function grilleTex() {
  // A fine woven mesh as a colour map (not cut-out holes), so it stays smooth at any size.
  const t = canvasTex(128, 128, (g, w, h) => {
    g.fillStyle = '#4a4e56'; g.fillRect(0, 0, w, h);
    g.fillStyle = '#16171a';
    for (let row = 0; row < 8; row++) {
      for (let col = 0; col < 8; col++) {
        const x = col * 16 + (row % 2 ? 8 : 0) + 4, y = row * 16 + 8;
        g.beginPath(); g.arc(x, y, 5.4, 0, Math.PI * 2); g.fill();
      }
    }
  });
  t.wrapS = t.wrapT = THREE.RepeatWrapping;
  t.repeat.set(14, 5);
  t.anisotropy = 2;
  return t;
}

// ---------- geometry ----------
function roundedRect(w, h, r) {
  const s = new THREE.Shape();
  const x = -w / 2, y = -h / 2;
  s.moveTo(x + r, y);
  s.lineTo(x + w - r, y); s.quadraticCurveTo(x + w, y, x + w, y + r);
  s.lineTo(x + w, y + h - r); s.quadraticCurveTo(x + w, y + h, x + w - r, y + h);
  s.lineTo(x + r, y + h); s.quadraticCurveTo(x, y + h, x, y + h - r);
  s.lineTo(x, y + r); s.quadraticCurveTo(x, y, x + r, y);
  return s;
}

const FRAME_W = 1.3, FRAME_H = 1.62, FRAME_D = 0.16, HOLE = 0.88, HOLE_Y = -0.12;

function frameGeometry() {
  const outer = roundedRect(FRAME_W, FRAME_H, 0.1);
  const holePath = new THREE.Path();
  const pts = roundedRect(HOLE, HOLE, 0.07).getPoints(8).map((p) => new THREE.Vector2(p.x, p.y + HOLE_Y));
  holePath.setFromPoints(pts.reverse());
  outer.holes.push(holePath);
  const geo = new THREE.ExtrudeGeometry(outer, {
    depth: FRAME_D, bevelEnabled: true, bevelThickness: 0.025, bevelSize: 0.022, bevelSegments: 4, curveSegments: 10,
  });
  geo.translate(0, 0, -FRAME_D / 2);
  geo.computeVertexNormals();
  return geo;
}

// ---------- the scene ----------
export function mount(opts) {
  const { canvas, section, captions, counter, ticks } = opts;
  const calm = window.matchMedia('(prefers-reduced-motion: reduce)');
  const wideQ = window.matchMedia('(min-width: 961px) and (min-height: 600px)');

  let renderer;
  try {
    renderer = new THREE.WebGLRenderer({ canvas, antialias: false, alpha: false, powerPreference: 'high-performance' });
  } catch (e) {
    return null;
  }
  renderer.setClearColor(BG, 1);
  renderer.outputColorSpace = THREE.SRGBColorSpace;
  renderer.toneMapping = THREE.ACESFilmicToneMapping;
  renderer.toneMappingExposure = 0.95;

  const scene = new THREE.Scene();
  scene.fog = new THREE.Fog(BG, 12, 34);
  const pmrem = new THREE.PMREMGenerator(renderer);
  scene.environment = pmrem.fromScene(new RoomEnvironment(), 0.04).texture;
  scene.environmentIntensity = 0.55;

  const camera = new THREE.PerspectiveCamera(32, 1, 0.1, 60);
  camera.position.set(-4.6, 0.7, 4.6);
  const look = new THREE.Vector3(MIC_X + 1.4, 0, 0);
  const camGoal = new THREE.Vector3();
  const lookGoal = new THREE.Vector3();

  const key = new THREE.DirectionalLight(0xfff3e6, 2.2);
  key.position.set(3, 6, 6);
  scene.add(key);
  const rim = new THREE.DirectionalLight(0xff6a3a, 1.7);
  rim.position.set(-4, 2, -6);
  scene.add(rim);
  const fill = new THREE.DirectionalLight(0x2ec4b6, 0.55);
  fill.position.set(6, -1, 3);
  scene.add(fill);

  // Floor: the dot grid of the app's Chain canvas.
  const floor = new THREE.Mesh(
    new THREE.PlaneGeometry(30, 15),
    new THREE.MeshBasicMaterial({ map: gridTex(), transparent: true, depthWrite: false, fog: true })
  );
  floor.rotation.x = -Math.PI / 2;
  floor.position.y = -1.42;
  scene.add(floor);

  // Materials
  const metal = new THREE.MeshPhysicalMaterial({ color: 0x23262c, metalness: 0.85, roughness: 0.34, clearcoat: 0.6, clearcoatRoughness: 0.25 });
  const steel = new THREE.MeshStandardMaterial({ color: 0x9a9ea6, metalness: 1, roughness: 0.3, envMapIntensity: 0.7 });
  const glassMat = new THREE.MeshPhysicalMaterial({
    color: 0x6fd6cc, metalness: 0, roughness: 0.06, transparent: true, opacity: 0.1,
    clearcoat: 1, clearcoatRoughness: 0.05, depthWrite: false, side: THREE.DoubleSide,
  });

  // ---------- blocks ----------
  const frameGeo = frameGeometry();
  const glassGeo = new THREE.BoxGeometry(HOLE - 0.02, HOLE - 0.02, 0.018);
  const glyphGeo = new THREE.PlaneGeometry(HOLE - 0.06, HOLE - 0.06);
  const labelGeo = new THREE.PlaneGeometry(1.08, 0.2);
  const screwGeo = new THREE.CylinderGeometry(0.042, 0.042, 0.05, 20);
  screwGeo.rotateX(Math.PI / 2);
  const slotGeo = new THREE.BoxGeometry(0.06, 0.012, 0.012);
  const darkSlot = new THREE.MeshBasicMaterial({ color: 0x0b0c0e });
  const SCREW_POS = [[-0.52, 0.68], [0.52, 0.68], [-0.52, -0.68], [0.52, -0.68]];
  const zFront = FRAME_D / 2 + 0.026;

  const rand = rng(7);
  const blocks = MODULES.map((m, i) => {
    const group = new THREE.Group();
    group.position.set(modX(i), -HOLE_Y, 0);
    scene.add(group);

    const parts = [];
    const add = (mesh, finalPos, finalRot, spreadZ, delay) => {
      mesh.position.copy(finalPos);
      mesh.rotation.copy(finalRot);
      group.add(mesh);
      const off = new THREE.Vector3((rand() - 0.5) * 1.6, (rand() - 0.5) * 1.8, spreadZ + (rand() - 0.5) * 0.8);
      const rot = new THREE.Euler((rand() - 0.5) * 1.6, (rand() - 0.5) * 1.8, (rand() - 0.5) * 1.2);
      parts.push({ mesh, finalPos: finalPos.clone(), finalRot: finalRot.clone(), off, rot, delay, phase: rand() * 6.28 });
    };

    const frame = new THREE.Mesh(frameGeo, metal);
    add(frame, new THREE.Vector3(0, 0, 0), new THREE.Euler(0, 0, 0), -0.6, 0);

    const glass = new THREE.Mesh(glassGeo, glassMat);
    add(glass, new THREE.Vector3(0, HOLE_Y, 0), new THREE.Euler(0, 0, 0), 1.4, 0.18);

    const glyphMat = new THREE.MeshBasicMaterial({
      map: glyphTex(m.id), transparent: true, opacity: 0.25, blending: THREE.AdditiveBlending, depthWrite: false, toneMapped: false,
    });
    const glyph = new THREE.Mesh(glyphGeo, glyphMat);
    add(glyph, new THREE.Vector3(0, HOLE_Y, 0.012), new THREE.Euler(0, 0, 0), 1.8, 0.22);

    const lt = labelTex(m);
    const labelMat = new THREE.MeshStandardMaterial({ map: lt, emissiveMap: lt, emissive: 0xffffff, emissiveIntensity: 0.15, roughness: 0.5, metalness: 0 });
    const label = new THREE.Mesh(labelGeo, labelMat);
    add(label, new THREE.Vector3(0, 0.6, zFront), new THREE.Euler(0, 0, 0), 1.5, 0.34);

    const screws = SCREW_POS.map(([x, y], k) => {
      const s = new THREE.Group();
      const head = new THREE.Mesh(screwGeo, steel);
      const slot = new THREE.Mesh(slotGeo, darkSlot);
      slot.position.z = 0.026;
      s.add(head, slot);
      add(s, new THREE.Vector3(x, y, zFront - 0.004), new THREE.Euler(0, 0, 0), 1.7, 0.52 + k * 0.05);
      return s;
    });

    return { group, parts, glyphMat, labelMat, screws, lock: 0 };
  });

  // ---------- mic: a generic end-address broadcast dynamic mic on a yoke ----------
  // Deliberately not modelled on any brand: tapered body, foam windscreen, hexagon end cap
  // (the Atomic Voice mark), orange ring. It points along +x, into the wave.
  const mic = new THREE.Group();
  mic.position.set(MIC_X - 0.12, 0.0, 0);
  mic.rotation.set(0, 0.42, 0);
  mic.scale.setScalar(0.8);
  scene.add(mic);
  const satin = new THREE.MeshPhysicalMaterial({ color: 0x1a1c20, metalness: 0.6, roughness: 0.44, clearcoat: 0.4, clearcoatRoughness: 0.35 });
  const trim = new THREE.MeshStandardMaterial({ color: 0xb59a6a, metalness: 1, roughness: 0.3, envMapIntensity: 0.7 });
  const rubber = new THREE.MeshStandardMaterial({ color: 0x131417, roughness: 0.8, metalness: 0 });
  const orange = new THREE.MeshStandardMaterial({ color: 0xff3b00, emissive: 0xff3b00, emissiveIntensity: 0.4, roughness: 0.45 });
  const lathe = (pts, seg = 72) => new THREE.LatheGeometry(pts.map(([r, y]) => new THREE.Vector2(r, y)), seg);

  // Everything on the mic's axis is built along +y, then turned to point along +x.
  const axis = new THREE.Group();
  axis.rotation.z = -Math.PI / 2;
  mic.add(axis);
  const body = new THREE.Mesh(lathe([[0, -0.8], [0.16, -0.8], [0.19, -0.78], [0.2, -0.74], [0.215, -0.4], [0.235, -0.04], [0.238, 0.0]]), satin);
  axis.add(body);
  const foamTex = canvasTex(256, 256, (g, w, h) => {
    const img = g.createImageData(w, h);
    for (let i = 0; i < w * h; i++) { const v = 90 + Math.random() * 120; img.data[i * 4] = img.data[i * 4 + 1] = img.data[i * 4 + 2] = v; img.data[i * 4 + 3] = 255; }
    g.putImageData(img, 0, 0);
  });
  foamTex.colorSpace = THREE.NoColorSpace;
  foamTex.wrapS = foamTex.wrapT = THREE.RepeatWrapping;
  foamTex.repeat.set(5, 2);
  const foamPts = [[0.242, 0.0]];
  for (let i = 1; i <= 16; i++) {
    const a = (i / 16) * Math.PI / 2;
    foamPts.push([0.27 * Math.cos(a) + 0.0001, 0.06 + 0.3 * Math.sin(a)]);
  }
  const foam = new THREE.Mesh(lathe(foamPts, 96), new THREE.MeshStandardMaterial({ color: 0x1d1e22, roughness: 1, metalness: 0, bumpMap: foamTex, bumpScale: 1.2 }));
  axis.add(foam);
  const ringO = new THREE.Mesh(new THREE.TorusGeometry(0.24, 0.012, 12, 96), orange);
  ringO.rotation.x = Math.PI / 2;
  ringO.position.y = 0.0;
  axis.add(ringO);
  const ringT = new THREE.Mesh(new THREE.TorusGeometry(0.205, 0.01, 12, 96), trim);
  ringT.rotation.x = Math.PI / 2;
  ringT.position.y = -0.62;
  axis.add(ringT);
  const cap = new THREE.Mesh(new THREE.CylinderGeometry(0.15, 0.15, 0.035, 6), trim);
  cap.position.y = -0.815;
  axis.add(cap);
  const capDot = new THREE.Mesh(new THREE.CylinderGeometry(0.03, 0.03, 0.01, 24), orange);
  capDot.position.y = -0.835;
  axis.add(capDot);

  // yoke: two arms from the body's sides down to a cross bar, with tension knobs
  const YX = -0.36, YZ = 0.27, YB = -0.44;
  [-1, 1].forEach((sgn) => {
    const arm = new THREE.Mesh(new THREE.BoxGeometry(0.06, -YB + 0.04, 0.022), satin);
    arm.position.set(YX, YB / 2, sgn * YZ);
    mic.add(arm);
    const knob = new THREE.Mesh(new THREE.CylinderGeometry(0.06, 0.06, 0.05, 32), trim);
    knob.rotation.x = Math.PI / 2;
    knob.position.set(YX, 0, sgn * (YZ + 0.035));
    mic.add(knob);
    const knurl = new THREE.Mesh(new THREE.TorusGeometry(0.06, 0.008, 8, 48), satin);
    knurl.position.set(YX, 0, sgn * (YZ + 0.06));
    mic.add(knurl);
  });
  const bar = new THREE.Mesh(new THREE.BoxGeometry(0.06, 0.03, YZ * 2 + 0.022), satin);
  bar.position.set(YX, YB, 0);
  mic.add(bar);
  // stand and weighted base
  const pole = new THREE.Mesh(new THREE.CylinderGeometry(0.024, 0.028, 1.3, 20), trim);
  pole.position.set(YX, YB - 0.65, 0);
  mic.add(pole);
  const base = new THREE.Mesh(lathe([[0, -1.8], [0.4, -1.8], [0.42, -1.79], [0.41, -1.77], [0.35, -1.75], [0.05, -1.74], [0, -1.74]], 96), new THREE.MeshStandardMaterial({ color: 0x0b0c0e, roughness: 0.95, metalness: 0 }));
  base.position.x = YX;
  mic.add(base);
  // cable from the back of the mic down to the floor
  const cable = new THREE.Mesh(new THREE.TubeGeometry(new THREE.CatmullRomCurve3([
    new THREE.Vector3(-0.85, 0, 0), new THREE.Vector3(-1.05, -0.05, 0.02), new THREE.Vector3(-1.12, -0.6, 0.1),
    new THREE.Vector3(-0.95, -1.5, 0.25), new THREE.Vector3(-0.5, -1.76, 0.45), new THREE.Vector3(0.3, -1.78, 0.6),
  ]), 64, 0.018, 8), rubber);
  mic.add(cable);

  // ---------- output node (the app's OUTPUT block) ----------
  const outNode = new THREE.Mesh(
    new THREE.BoxGeometry(1.5, 0.76, 0.06),
    [metal, metal, metal, metal, new THREE.MeshStandardMaterial({ color: 0xa9a69f, map: nodeTex('#efe9dc', '#15161a', 'OUTPUT', 'To virtual mic'), roughness: 0.7, envMapIntensity: 0.4 }), metal]
  );
  outNode.position.set(OUT_X, 0, 0);
  scene.add(outNode);

  // ---------- the voice wave ----------
  const N = 700;
  const WX0 = MIC_X + 0.16, WX1 = OUT_X - 0.76;
  const pos = new Float32Array(N * 3);
  const col = new Float32Array(N * 3);
  for (let i = 0; i < N; i++) pos[i * 3] = lerp(WX0, WX1, i / (N - 1));
  const waveGeo = new LineGeometry();
  waveGeo.setPositions(pos);
  waveGeo.setColors(col);
  const waveMat = new LineMaterial({ linewidth: 2.6, vertexColors: true, worldUnits: false, toneMapped: false, transparent: true });
  const wave = new Line2(waveGeo, waveMat);
  wave.frustumCulled = false;
  scene.add(wave);
  const posBuf = waveGeo.attributes.instanceStart.data;
  const colBuf = waveGeo.attributes.instanceColorStart.data;

  const RAW = new THREE.Color(0xff6a3a).multiplyScalar(1.7);
  const CLEAN = new THREE.Color(0x3fd9cb).multiplyScalar(1.15);
  const tmp = new THREE.Color();

  function signal(x, t, locks) {
    const s = x - t * 1.5;
    const gap = smooth(-0.35, 0.1, Math.sin(s * 0.5 + 0.6));
    const syll = 0.5 + 0.5 * Math.pow(Math.sin(s * 1.8 + 1), 2);
    let loud = 0.5 + 0.5 * Math.sin(s * 0.23 + 2.1);
    const hiss = (Math.sin(x * 57 + t * 31) + Math.sin(x * 83 - t * 47) + Math.sin(x * 131 + t * 17)) * 0.034;
    let hum = Math.sin(x * 2.3 - t * 4.5) * 0.075;
    let sib = smooth(0.9, 1, Math.sin(s * 0.9 + 0.3)) * Math.sin(s * 40) * 0.2 * gap;
    let hissK = 1, gateK = 1, compK = 0, limK = 0;
    for (let i = 0; i < 6; i++) {
      const k = locks[i] * smooth(modX(i) - 0.3, modX(i) + 0.3, x);
      if (k <= 0) continue;
      if (i === 0) hissK = 1 - 0.95 * k;
      else if (i === 1) gateK = 1 - k * (1 - gap);
      else if (i === 2) hum *= 1 - k;
      else if (i === 3) sib *= 1 - 0.85 * k;
      else if (i === 4) compK = k;
      else limK = k;
    }
    loud = lerp(loud, 0.82, compK);
    const voice = gap * syll * (0.2 + 0.8 * loud) * (Math.sin(s * 23) * 0.75 + Math.sin(s * 37 + 1.3) * 0.25) * 0.34;
    let y = (voice + hiss * hissK + hum + sib) * gateK;
    const c = 0.27;
    y = lerp(y, c * Math.tanh(y / c), limK);
    return y;
  }

  const locks = new Float32Array(6);
  function updateWave(t) {
    const pa = posBuf.array, ca = colBuf.array;
    let prevY = 0, prevC = null;
    for (let i = 0; i < N; i++) {
      const x = lerp(WX0, WX1, i / (N - 1));
      // the wave fades in from the mic
      const fade = smooth(WX0, WX0 + 0.5, x);
      const y = signal(x, t, locks) * fade;
      let clean = 0;
      for (let k = 0; k < 6; k++) clean += locks[k] * smooth(modX(k) - 0.3, modX(k) + 0.3, x);
      const cl = clean / 6;
      tmp.copy(RAW).lerp(CLEAN, 1 - (1 - cl) * (1 - cl));
      tmp.multiplyScalar(0.35 + 0.65 * fade);
      if (i > 0) {
        const j = (i - 1) * 6;
        pa[j] = lerp(WX0, WX1, (i - 1) / (N - 1)); pa[j + 1] = prevY; pa[j + 2] = 0;
        pa[j + 3] = x; pa[j + 4] = y; pa[j + 5] = 0;
        ca[j] = prevC.r; ca[j + 1] = prevC.g; ca[j + 2] = prevC.b;
        ca[j + 3] = tmp.r; ca[j + 4] = tmp.g; ca[j + 5] = tmp.b;
      }
      prevY = y;
      prevC = prevC || new THREE.Color();
      prevC.copy(tmp);
    }
    posBuf.needsUpdate = true;
    colBuf.needsUpdate = true;
  }

  // ---------- post ----------
  const target = new THREE.WebGLRenderTarget(2, 2, { type: THREE.HalfFloatType, samples: 4 });
  const composer = new EffectComposer(renderer, target);
  composer.addPass(new RenderPass(scene, camera));
  const bloom = new UnrealBloomPass(new THREE.Vector2(2, 2), 0.38, 0.4, 0.92);
  composer.addPass(bloom);
  composer.addPass(new OutputPass());

  // ---------- layout ----------
  let W = 1, H = 1, wide = false;
  function resize() {
    const r = canvas.getBoundingClientRect();
    W = Math.max(1, Math.round(r.width)); H = Math.max(1, Math.round(r.height));
    const dpr = Math.min(window.devicePixelRatio || 1, 1.75);
    renderer.setPixelRatio(dpr);
    renderer.setSize(W, H, false);
    composer.setPixelRatio(dpr);
    composer.setSize(W, H);
    camera.aspect = W / H;
    wide = wideQ.matches;
    // On wide screens the copy sits on the left, so the scene's centre moves right.
    applyShift(true);
    waveMat.resolution.set(W * dpr, H * dpr);
    render(true);
  }

  let viewShift = 1, shiftNow = -1;
  function applyShift(force) {
    const s = wide ? viewShift : 0;
    if (!force && Math.abs(s - shiftNow) < 0.002) return;
    shiftNow = s;
    if (s > 0) camera.setViewOffset(W, H, -W * 0.17 * s, 0, W, H); else camera.clearViewOffset();
    camera.updateProjectionMatrix();
  }

  // ---------- timeline ----------
  function sectionProgress() {
    const r = section.getBoundingClientRect();
    const run = section.offsetHeight - (window.innerHeight - 65);
    if (run <= 0) return 1;
    return clamp01((65 - r.top) / run);
  }

  let stage = -1;
  function setStage(p) {
    let s = 0;
    if (p >= T_END) s = MODULES.length + 1;
    else if (p >= T_INTRO) s = 1 + Math.min(MODULES.length - 1, Math.floor((p - T_INTRO) / T_SLICE));
    if (s === stage) return;
    stage = s;
    section.classList.toggle('done', s === MODULES.length + 1);
    captions.forEach((c, i) => {
      c.classList.toggle('on', i === s);
      if (i === s) c.setAttribute('aria-current', 'step'); else c.removeAttribute('aria-current');
    });
    ticks.forEach((tk, i) => tk.classList.toggle('on', i <= s));
    if (counter) counter.textContent = String(s + 1).padStart(2, '0') + ' / ' + String(captions.length).padStart(2, '0');
  }

  function pose(p, t) {
    for (let i = 0; i < blocks.length; i++) {
      const b = blocks[i];
      const u = clamp01((p - (T_INTRO + i * T_SLICE)) / T_SLICE);
      for (const part of b.parts) {
        const raw = clamp01((u - part.delay * 0.9) / 0.5);
        const e = part.delay > 0.5 ? easeOut(raw) : easeOutBack(raw);
        const away = 1 - e;
        const bob = Math.sin(t * 0.7 + part.phase) * 0.07 * away;
        part.mesh.position.set(
          part.finalPos.x + part.off.x * away,
          part.finalPos.y + part.off.y * away + bob,
          part.finalPos.z + part.off.z * away
        );
        part.mesh.rotation.set(
          part.finalRot.x + part.rot.x * away,
          part.finalRot.y + part.rot.y * away,
          part.finalRot.z + part.rot.z * away
        );
      }
      // screws turn as they go in
      b.screws.forEach((s, k) => { s.children[1].rotation.z = (1 - clamp01((u - 0.55 - k * 0.05) / 0.4)) * 9 + 0.6 + k; });
      b.lock = smooth(0.78, 1, u);
      locks[i] = b.lock;
      b.labelMat.emissiveIntensity = 0.1 + 0.32 * b.lock;
      b.glyphMat.opacity = 0.12 + 0.7 * b.lock;
    }
    // camera path
    const f = p < T_INTRO ? -1.35 + (p / T_INTRO) * 1.2 : (p - T_INTRO) / T_SLICE - 0.15;
    const fx = THREE.MathUtils.clamp(f, -1.35, MODULES.length - 0.6);
    const cx = X0 + fx * STEP_X;
    camGoal.set(cx + 1.5, 0.95, 6.3);
    lookGoal.set(cx - 0.05, -0.05, 0);
    const out = smooth(T_END - 0.02, 0.97, p);
    camGoal.lerp(new THREE.Vector3(0.1, 1.5, wide ? 17.5 : 21), out);
    lookGoal.lerp(new THREE.Vector3(0.1, wide ? -1.05 : -0.2, 0), out);
    viewShift = 1 - out;
  }

  // ---------- loop ----------
  let mode = 'pin';
  let visible = false;
  let raf = 0;
  let last = performance.now();
  let clock = 0;
  let first = true;
  let lastP = 0;

  function render(force) {
    if (!force && !visible) return;
    composer.render();
  }

  function frame(now) {
    raf = 0;
    const dt = Math.min(0.1, (now - last) / 1000);
    last = now;
    clock += dt;
    let p;
    if (mode === 'pin') p = sectionProgress();
    else if (mode === 'loop') p = Math.min(1, (clock % 17) / 13.5);
    else p = 1;
    setStage(p);
    pose(p, clock);
    updateWave(mode === 'still' ? 2.2 : clock);
    const jump = Math.abs(p - lastP) > 0.15;
    lastP = p;
    const k = first || jump ? 1 : 1 - Math.exp(-dt * 6);
    first = false;
    camera.position.lerp(camGoal, k);
    look.lerp(lookGoal, k);
    camera.lookAt(look);
    applyShift(false);
    render(true);
    if (visible && mode !== 'still') raf = requestAnimationFrame(frame);
  }
  function kick() { if (!raf) { last = performance.now(); raf = requestAnimationFrame(frame); } }

  function setMode() {
    mode = calm.matches ? 'still' : wideQ.matches ? 'pin' : 'loop';
    first = true;
    resize();
    kick();
  }

  const io = new IntersectionObserver((entries) => {
    visible = entries.some((e) => e.isIntersecting);
    if (visible) kick();
  }, { rootMargin: '200px 0px' });
  io.observe(canvas);
  new ResizeObserver(() => { resize(); kick(); }).observe(canvas);
  calm.addEventListener('change', setMode);
  wideQ.addEventListener('change', setMode);
  document.addEventListener('visibilitychange', () => { if (!document.hidden) kick(); });
  canvas.addEventListener('webglcontextlost', (e) => { e.preventDefault(); section.classList.add('no-3d'); });

  setMode();
  return { renderer };
}
