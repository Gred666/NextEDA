// Pure offline OBJ/MTL validators shared by the 3D viewer bundle and Node unit tests.
const TEXTURE_DIRECTIVE_RE = /^\s*(?:map_\w+|norm|bump|disp|decal|refl)\s+(.+)$/i;

/** Strips external texture URLs so MTLLoader never triggers network or CSP img-src loads. */
export function sanitizeMtl(mtlText) {
  if (typeof mtlText !== "string" || !mtlText.trim()) return null;
  if (mtlText.includes("\0")) throw new Error("MTL 文件包含非法二进制字符");
  let sawMaterial = false;
  const kept = [];
  for (const raw of mtlText.split(/\r?\n/)) {
    const line = raw.trim();
    if (/^newmtl\s+\S+/i.test(line)) sawMaterial = true;
    const tex = TEXTURE_DIRECTIVE_RE.exec(line);
    if (tex && !/^data:image\//i.test(tex[1].trim())) continue;
    kept.push(raw);
  }
  if (!sawMaterial) throw new Error("MTL 文件缺少有效的材质定义（newmtl）");
  return kept.join("\n");
}

export function validateObj(objText) {
  if (typeof objText !== "string" || !objText.trim()) throw new Error("OBJ 内容为空");
  if (objText.includes("\0")) throw new Error("OBJ 文件包含非法二进制字符");
  if (!/^\s*v\s+[-+\d.eE]+\s+[-+\d.eE]+\s+[-+\d.eE]+/m.test(objText) || !/^\s*f\s+\S+/m.test(objText)) {
    throw new Error("OBJ 文件缺少有效的顶点或三角面");
  }
}
