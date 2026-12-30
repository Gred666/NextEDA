import {
  Box3, Color, DirectionalLight, HemisphereLight, MeshPhongMaterial,
  PerspectiveCamera, Scene, Vector3, WebGLRenderer,
} from "three";
import { OrbitControls } from "three/examples/jsm/controls/OrbitControls.js";
import { MTLLoader } from "three/examples/jsm/loaders/MTLLoader.js";
import { OBJLoader } from "three/examples/jsm/loaders/OBJLoader.js";
import { viewDistance } from "./scene.mjs";
import { sanitizeMtl, validateObj } from "./validate.mjs";

export function createViewer(canvas, { onError, onRestore } = {}) {
  const renderer = new WebGLRenderer({ canvas, antialias: true, powerPreference: "default" });
  renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 2));
  const scene = new Scene();
  const camera = new PerspectiveCamera(38, 1, 0.1, 20000);
  scene.add(new HemisphereLight(0xffffff, 0x3a3a3e, 0.95));
  const key = new DirectionalLight(0xffffff, 1.05);
  key.position.set(1, 1.2, 1.8);
  const fill = new DirectionalLight(0xeef2f7, 0.45);
  fill.position.set(-1.2, -0.8, -1.4);
  scene.add(key, fill);

  const controls = new OrbitControls(camera, canvas);
  controls.enableDamping = true;
  controls.dampingFactor = 0.08;
  let root = null, size = new Vector3(1, 1, 1), side = "top";
  let raf = 0, frames = 0, disposed = false, dirty = true;

  const schedule = () => { if (!disposed && !raf) raf = requestAnimationFrame(tick); };
  const tick = () => {
    raf = 0;
    if (disposed) return;
    const moving = controls.update();
    if (dirty || moving) { renderer.render(scene, camera); frames += 1; dirty = false; }
    if (moving) schedule();
  };
  controls.addEventListener("change", () => { dirty = true; schedule(); });

  const syncTheme = () => {
    const bg = getComputedStyle(canvas).backgroundColor;
    scene.background = new Color(bg && bg !== "rgba(0, 0, 0, 0)" ? bg : "#fffefd");
    dirty = true; schedule();
  };
  const resize = () => {
    const w = Math.max(1, canvas.clientWidth), h = Math.max(1, canvas.clientHeight);
    renderer.setSize(w, h, false);
    camera.aspect = w / h;
    camera.updateProjectionMatrix();
    dirty = true; schedule();
  };
  const clearModel = () => {
    if (!root) return;
    scene.remove(root);
    root.traverse((o) => {
      if (o.geometry) o.geometry.dispose();
      for (const m of Array.isArray(o.material) ? o.material : o.material ? [o.material] : []) m.dispose();
    });
    root = null;
  };
  const frameCamera = (targetSide, isometric) => {
    const diag = Math.max(size.length(), 1);
    const dist = viewDistance(diag / 2, camera.fov, camera.aspect) * 1.05;
    const sign = targetSide === "bottom" ? -1 : 1;
    camera.up.set(0, 1, 0);
    camera.position.set(isometric ? dist * 0.28 * sign : 0, isometric ? -dist * 0.35 : -dist * 0.001, dist * sign);
    controls.target.set(0, 0, 0);
    controls.minDistance = diag * 0.12;
    controls.maxDistance = Math.max(diag * 8, dist * 2);
    camera.near = Math.max(0.05, diag * 0.002);
    camera.far = Math.max(diag * 25, dist * 4);
    camera.updateProjectionMatrix();
    controls.update();
    side = targetSide;
    dirty = true; schedule();
  };
  const loadModel = (objText, mtlText) => {
    validateObj(objText);
    const cleanMtl = sanitizeMtl(mtlText);
    const objLoader = new OBJLoader();
    if (cleanMtl) { const mats = new MTLLoader().parse(cleanMtl, ""); mats.preload(); objLoader.setMaterials(mats); }
    const parsed = objLoader.parse(objText);
    let triangles = 0;
    const fallback = new MeshPhongMaterial({ color: 0x2a6f47, shininess: 28 });
    parsed.traverse((o) => {
      if (!o.isMesh || !o.geometry) return;
      const pos = o.geometry.getAttribute("position");
      if (!pos || pos.count === 0) return;
      for (let i = 0; i < pos.array.length; i++) if (!Number.isFinite(pos.array[i])) throw new Error("OBJ 含非法坐标");
      if (!o.geometry.getAttribute("normal")) o.geometry.computeVertexNormals();
      if (!cleanMtl) o.material = fallback;
      triangles += o.geometry.index ? o.geometry.index.count / 3 : pos.count / 3;
    });
    if (triangles === 0) throw new Error("OBJ 中没有可绘制的三角面");
    clearModel();
    const rawBox = new Box3().setFromObject(parsed);
    parsed.position.sub(rawBox.getCenter(new Vector3()));
    root = parsed; size = rawBox.getSize(new Vector3());
    scene.add(root);
    frameCamera("top", true);
    return { triangles: Math.round(triangles), size: [size.x, size.y, size.z] };
  };

  canvas.addEventListener("webglcontextlost", (e) => { e.preventDefault(); onError?.("WebGL 上下文丢失"); });
  // three.js rebuilds its GPU state by itself; the page has to take the error card away.
  canvas.addEventListener("webglcontextrestored", () => { onRestore?.(); dirty = true; schedule(); });
  syncTheme(); resize();
  return {
    loadModel, clearModel, resize, syncTheme,
    fitToView: () => frameCamera(side, true),
    setSide: (next) => frameCamera(next === "bottom" ? "bottom" : "top", false),
    zoomBy: (k) => { camera.position.sub(controls.target).multiplyScalar(k).add(controls.target); controls.update(); dirty = true; schedule(); },
    orbitBy: (dx, dy) => {
      const off = camera.position.clone().sub(controls.target).applyAxisAngle(new Vector3(0, 0, 1), dx).applyAxisAngle(new Vector3(1, 0, 0), dy);
      camera.position.copy(controls.target).add(off); controls.update(); dirty = true; schedule();
    },
    getState: () => ({ side, frames, hasModel: Boolean(root), cam: camera.position.toArray() }),
    dispose: () => { disposed = true; cancelAnimationFrame(raf); clearModel(); controls.dispose(); renderer.dispose(); },
  };
}
