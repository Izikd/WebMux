//! Finds and downloads icon candidates for a service, like the Swift editor:
//! `<link rel=icon|apple-touch-icon|msapplication…>`, the web app manifest's
//! icons, and `/favicon.ico`. Candidates are scored the same way.

use std::collections::HashSet;
use std::io::Read;
use std::time::Duration;

use base64::Engine;
use image::imageops::FilterType;
use serde::Serialize;
use url::Url;

const UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 \
                  (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const MAX_BYTES: u64 = 5 * 1024 * 1024;

#[derive(Clone, Serialize)]
pub struct IconOption {
    /// 64×64 PNG, base64, ready to save as `<id>.png`.
    pub png_base64: String,
    pub label: String,
    pub source_url: String,
    #[serde(skip)]
    score: i64,
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout(Duration::from_secs(10)).user_agent(UA).build()
}

fn get_bytes(agent: &ureq::Agent, url: &str) -> Option<(Vec<u8>, String)> {
    let resp = agent.get(url).call().ok()?;
    let final_url = resp.get_url().to_string();
    let mut buf = Vec::new();
    resp.into_reader().take(MAX_BYTES).read_to_end(&mut buf).ok()?;
    Some((buf, final_url))
}

/// Normalises what the user typed into a URL: adds https:// when no scheme is given.
pub fn normalize_url(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let with_scheme = if raw.starts_with("http://") || raw.starts_with("https://") {
        raw.to_string()
    } else {
        format!("https://{raw}")
    };
    Url::parse(&with_scheme).ok().filter(|u| u.host_str().is_some()).map(|_| with_scheme)
}

/// Blocking: run off the main thread.
pub fn find_icons(page_url: &str) -> Vec<IconOption> {
    let Ok(base) = Url::parse(page_url) else { return vec![] };
    let agent = agent();
    let mut candidates: Vec<(String, String)> = vec![]; // (url, label)

    if let Some((html, final_url)) = get_bytes(&agent, page_url) {
        let html = String::from_utf8_lossy(&html);
        let final_url = Url::parse(&final_url).unwrap_or(base.clone());
        let doc = scraper::Html::parse_document(&html);
        let links = scraper::Selector::parse("link[rel][href]").unwrap();
        let mut manifest = None;
        for link in doc.select(&links) {
            let rel = link.value().attr("rel").unwrap_or("").to_lowercase();
            let Some(href) = link.value().attr("href").and_then(|h| final_url.join(h).ok()) else { continue };
            if rel.split_whitespace().any(|r| r == "manifest") {
                manifest.get_or_insert(href);
            } else if rel.contains("icon") || rel.contains("apple-touch") || rel.contains("msapplication") {
                candidates.push((href.to_string(), format!("HTML · {rel}")));
            }
        }
        if let Some(manifest) = manifest {
            candidates.extend(manifest_icons(&agent, &manifest));
        }
    }
    if let Some(host) = base.host_str() {
        candidates.push((format!("{}://{host}/favicon.ico", base.scheme()), "ICO".into()));
    }

    let mut seen = HashSet::new();
    let mut results: Vec<IconOption> = candidates
        .into_iter()
        .filter(|(u, _)| seen.insert(u.clone()))
        .filter_map(|(u, label)| download_icon(&agent, &u, &label))
        .collect();
    results.sort_by(|a, b| b.score.cmp(&a.score));
    results
}

fn manifest_icons(agent: &ureq::Agent, manifest: &Url) -> Vec<(String, String)> {
    let Some((data, _)) = get_bytes(agent, manifest.as_str()) else { return vec![] };
    let Ok(json) = serde_json::from_slice::<serde_json::Value>(&data) else { return vec![] };
    let Some(icons) = json.get("icons").and_then(|v| v.as_array()) else { return vec![] };
    icons
        .iter()
        .filter_map(|icon| {
            let src = icon.get("src")?.as_str()?;
            let url = manifest.join(src).ok()?;
            let sizes = icon.get("sizes").and_then(|s| s.as_str()).unwrap_or("?");
            Some((url.to_string(), format!("Manifest · {sizes}")))
        })
        .collect()
}

fn download_icon(agent: &ureq::Agent, url: &str, label: &str) -> Option<IconOption> {
    let (data, _) = get_bytes(agent, url)?;
    let img = image::load_from_memory(&data).ok()?;
    let (w, h) = (img.width(), img.height());
    // Same as the Swift app: draw into a 64×64 square.
    let resized = img.resize_exact(64, 64, FilterType::Lanczos3);
    let mut png = Vec::new();
    resized.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).ok()?;
    let label = format!("{label} · {w}×{h}");
    Some(IconOption {
        png_base64: base64::engine::general_purpose::STANDARD.encode(&png),
        score: score(&label, w.max(h) as i64),
        label,
        source_url: url.to_string(),
    })
}

fn score(label: &str, dim: i64) -> i64 {
    let label = label.to_lowercase();
    let mut score = if label.contains("manifest") {
        500
    } else if label.contains("apple-touch") {
        400
    } else if label.contains("html") {
        200
    } else if label.contains("ico") {
        50
    } else {
        0
    };
    score += if (128..=512).contains(&dim) {
        300
    } else if dim >= 64 {
        150
    } else if dim >= 32 {
        50
    } else {
        0
    };
    score += dim.min(512);
    if dim < 32 {
        score -= 200;
    }
    score
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_urls() {
        assert_eq!(normalize_url(" web.whatsapp.com ").as_deref(), Some("https://web.whatsapp.com"));
        assert_eq!(normalize_url("http://ha.local:8123").as_deref(), Some("http://ha.local:8123"));
        assert_eq!(normalize_url(""), None);
    }

    #[test]
    fn prefers_large_manifest_icons() {
        assert!(score("Manifest · 192x192 · 192×192", 192) > score("ICO · 16×16", 16));
        assert!(score("HTML · apple-touch-icon · 180×180", 180) > score("HTML · icon · 32×32", 32));
    }
}
