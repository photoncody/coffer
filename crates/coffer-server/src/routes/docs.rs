//! The documentation in the repository's `docs/` folder, built into the
//! binary so it can be read from inside the app.

use axum::Json;
use axum::extract::Path;
use pulldown_cmark::{CowStr, Event, Options, Parser, Tag, html};
use rust_embed::RustEmbed;
use serde::Serialize;

use crate::error::{AppError, AppResult};

#[derive(RustEmbed)]
#[folder = "../../docs/"]
#[include = "*.md"]
struct Docs;

#[derive(Serialize)]
pub struct DocEntry {
    slug: String,
    title: String,
}

#[derive(Serialize)]
pub struct DocPage {
    slug: String,
    title: String,
    html: String,
}

/// `01-getting-started.md` -> `getting-started`
fn slug_of(file: &str) -> String {
    let stem = file.trim_end_matches(".md");
    match stem.split_once('-') {
        Some((prefix, rest)) if prefix.bytes().all(|b| b.is_ascii_digit()) => rest.to_string(),
        _ => stem.to_string(),
    }
}

fn title_of(markdown: &str, slug: &str) -> String {
    markdown
        .lines()
        .find_map(|l| l.strip_prefix("# "))
        .map(|t| t.trim().to_string())
        .unwrap_or_else(|| slug.replace('-', " "))
}

fn files() -> Vec<String> {
    let mut files: Vec<String> = Docs::iter().filter(|f| !f.contains('/')).map(|f| f.to_string()).collect();
    files.sort();
    files
}

pub async fn list() -> Json<Vec<DocEntry>> {
    Json(
        files()
            .into_iter()
            .filter_map(|file| {
                let content = Docs::get(&file)?;
                let slug = slug_of(&file);
                let title = title_of(&String::from_utf8_lossy(&content.data), &slug);
                Some(DocEntry { slug, title })
            })
            .collect(),
    )
}

pub async fn page(Path(slug): Path<String>) -> AppResult<Json<DocPage>> {
    let file = files().into_iter().find(|f| slug_of(f) == slug).ok_or(AppError::NotFound)?;
    let content = Docs::get(&file).ok_or(AppError::NotFound)?;
    let markdown = String::from_utf8_lossy(&content.data);
    Ok(Json(DocPage { title: title_of(&markdown, &slug), html: render(&markdown), slug }))
}

/// Renders markdown, pointing links between docs (`05-igdb.md#x`) at the
/// in-app pages (`docs/igdb#x`). Raw HTML in the docs is escaped.
fn render(markdown: &str) -> String {
    let parser =
        Parser::new_ext(markdown, Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH).map(|event| match event {
            Event::Start(Tag::Link { link_type, dest_url, title, id }) => {
                let dest = rewrite_link(&dest_url).map(CowStr::from).unwrap_or(dest_url);
                Event::Start(Tag::Link { link_type, dest_url: dest, title, id })
            }
            Event::Html(raw) | Event::InlineHtml(raw) => Event::Text(raw),
            other => other,
        });
    let mut out = String::new();
    html::push_html(&mut out, parser);
    out
}

fn rewrite_link(dest: &str) -> Option<String> {
    if dest.contains("://") || dest.starts_with('/') || dest.starts_with('#') {
        return None;
    }
    let (path, anchor) = match dest.split_once('#') {
        Some((p, a)) => (p, format!("#{a}")),
        None => (dest, String::new()),
    };
    let file = path.trim_start_matches("./");
    if !file.ends_with(".md") || file.contains('/') {
        return None;
    }
    Some(format!("docs/{}{anchor}", slug_of(file)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_and_links() {
        assert_eq!(slug_of("05-igdb.md"), "igdb");
        assert_eq!(slug_of("readme.md"), "readme");
        assert_eq!(rewrite_link("05-igdb.md#credentials").as_deref(), Some("docs/igdb#credentials"));
        assert_eq!(rewrite_link("https://example.com/a.md"), None);
        assert_eq!(rewrite_link("../README.md"), None);
    }

    #[test]
    fn escapes_raw_html() {
        let html = render("hi <script>alert(1)</script>");
        assert!(!html.contains("<script>"));
    }

    #[test]
    fn every_doc_has_a_title() {
        for file in files() {
            let content = Docs::get(&file).unwrap();
            assert!(String::from_utf8_lossy(&content.data).starts_with("# "), "{file} must start with a # heading");
        }
    }
}
