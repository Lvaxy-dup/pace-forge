// Placeholder bundle until `cd web && npm install && npm run build` (or `bun install && bun run build`) is executed.
const root = document.getElementById('root');
if (root) {
  const wrap = document.createElement('div');
  wrap.className = 'pf-stub';
  const h = document.createElement('h2');
  h.textContent = 'pace-forge 前端尚未构建';
  const p = document.createElement('p');
  p.textContent = '请在仓库 web/ 目录执行前端构建以生成 React + Tailwind v4 产物，再重新编译 Rust 二进制：';
  const pre = document.createElement('pre');
  pre.textContent = 'cd web\nnpm install && npm run build\ncd ..\ncargo build --release --locked';
  wrap.append(h, p, pre);
  root.appendChild(wrap);
}
