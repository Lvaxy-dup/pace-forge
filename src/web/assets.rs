#![allow(
    clippy::case_sensitive_file_extension_comparisons,
    reason = "只认小写扩展名是故意的：大写不是本工具导出的格式"
)]
#![allow(
    clippy::doc_markdown,
    reason = "文档里这些是专有名词和路径，加反引号会把正文切碎"
)]

//! 控制台前端静态资源表：React 19 + TypeScript + Tailwind v4（Vite 构建产物），经 `respond_static` 下发。
//!
//! 源码位于 `web/src/`，构建由 `web/vite.config.ts` 输出固定文件名到 `web/dist/`：
//! - `web/dist/index.html`
//! - `web/dist/assets/app.css`
//! - `web/dist/assets/app.js`
//! - `web/dist/vendor/leaflet/*`（本地化 Leaflet 1.9.4，零外链依赖）

/// Web 控制台首页骨架。样式与脚本经 `<link>` / `<script src>` 引用
/// `STATIC_ASSETS` 里的本地静态路由，引用与路由的双向一致性由
/// `skeleton_asset_references_and_routes_agree` 钉住。
pub(super) const INDEX_HTML: &str = include_str!("../../web/dist/index.html");

/// 本地静态资源表 `(路由路径, 内容, Content-Type)`。
pub(super) const STATIC_ASSETS: &[(&str, &[u8], &str)] = &[
    (
        "/assets/app.css",
        include_str!("../../web/dist/assets/app.css").as_bytes(),
        "text/css; charset=utf-8",
    ),
    (
        "/assets/app.js",
        include_str!("../../web/dist/assets/app.js").as_bytes(),
        "application/javascript; charset=utf-8",
    ),
    // Leaflet 1.9.4，BSD-2-Clause，许可证见 vendor/leaflet/LICENSE。
    (
        "/vendor/leaflet/leaflet.js",
        include_bytes!("../../web/dist/vendor/leaflet/leaflet.js"),
        "application/javascript; charset=utf-8",
    ),
    (
        "/vendor/leaflet/leaflet.css",
        include_bytes!("../../web/dist/vendor/leaflet/leaflet.css"),
        "text/css; charset=utf-8",
    ),
    (
        "/vendor/leaflet/images/marker-icon.png",
        include_bytes!("../../web/dist/vendor/leaflet/images/marker-icon.png"),
        "image/png",
    ),
    (
        "/vendor/leaflet/images/marker-icon-2x.png",
        include_bytes!("../../web/dist/vendor/leaflet/images/marker-icon-2x.png"),
        "image/png",
    ),
    (
        "/vendor/leaflet/images/marker-shadow.png",
        include_bytes!("../../web/dist/vendor/leaflet/images/marker-shadow.png"),
        "image/png",
    ),
    (
        "/vendor/leaflet/images/layers.png",
        include_bytes!("../../web/dist/vendor/leaflet/images/layers.png"),
        "image/png",
    ),
    (
        "/vendor/leaflet/images/layers-2x.png",
        include_bytes!("../../web/dist/vendor/leaflet/images/layers-2x.png"),
        "image/png",
    ),
];

#[cfg(test)]
mod tests {
    use super::{INDEX_HTML, STATIC_ASSETS};

    /// 骨架里的本地静态引用（href="/…"、src="/…"）必须与 STATIC_ASSETS 双向一致。
    #[test]
    fn skeleton_asset_references_and_routes_agree() {
        let mut referenced = Vec::new();
        for needle in ["href=\"/", "src=\"/"] {
            let mut rest: &str = INDEX_HTML;
            while let Some(i) = rest.find(needle) {
                let start = i + needle.len();
                let end = rest[start..].find('"').expect("本地静态引用缺闭合引号");
                referenced.push(format!("/{}", &rest[start..start + end]));
                rest = &rest[start + end..];
            }
        }
        assert!(!referenced.is_empty(), "骨架里没扫到任何本地静态引用");

        for p in &referenced {
            assert!(
                STATIC_ASSETS.iter().any(|(route, ..)| route == p),
                "骨架引用 {p} 没有对应静态路由，浏览器会拿到 404"
            );
        }
        let from_css = css_referenced_vendor_paths();
        for p in &from_css {
            assert!(
                STATIC_ASSETS.iter().any(|(route, ..)| route == p),
                "leaflet.css 引用了 {p}，但静态路由表里没有它（图标会 404）"
            );
        }
        let runtime_icon = |route: &str| route.starts_with("/vendor/leaflet/images/");
        let referenced_routes: Vec<&str> = referenced
            .iter()
            .map(String::as_str)
            .chain(from_css.iter().map(String::as_str))
            .chain(
                STATIC_ASSETS
                    .iter()
                    .map(|(route, ..)| *route)
                    .filter(|route| runtime_icon(route)),
            )
            .collect();
        for (route, ..) in STATIC_ASSETS {
            assert!(
                referenced_routes.contains(route),
                "静态路由 {route} 骨架里没有引用，是永远不会被拉取的死路由"
            );
        }
    }

    /// 骨架里不能再出现外链或内联脚本（保证 CSP `script-src 'self'` 成立）。
    #[test]
    fn skeleton_has_no_external_references_or_inline_scripts() {
        for needle in ["src=\"http", "href=\"http", "url(http", "<script>"] {
            assert!(!INDEX_HTML.contains(needle), "骨架出现禁用片段: {needle}");
        }
        assert!(
            INDEX_HTML.contains("id=\"root\""),
            "缺少 React 挂载点 #root"
        );
    }

    fn css_referenced_vendor_paths() -> Vec<String> {
        let css = STATIC_ASSETS
            .iter()
            .find(|(p, ..)| *p == "/vendor/leaflet/leaflet.css")
            .map(|(_, body, _)| String::from_utf8_lossy(body).into_owned())
            .expect("leaflet.css 必须在静态资源表里");
        let mut out = Vec::new();
        let mut rest = css.as_str();
        while let Some(i) = rest.find("url(images/") {
            let start = i + "url(".len();
            let end = rest[start..].find(')').expect("url() 缺右括号");
            out.push(format!("/vendor/leaflet/{}", &rest[start..start + end]));
            rest = &rest[start + end..];
        }
        out
    }
}
