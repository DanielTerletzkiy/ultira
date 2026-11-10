//! People's real avatars from Jira, Bitbucket and GitHub: downloaded in the background (with the
//! right credentials per host), cached on disk, and looked up by URL when rendering.

use std::collections::{BTreeMap, BTreeSet};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::RwLock;

use gpui_kit::*;

use crate::hub::Hub;

/// Avatar URL → local image file.
static CACHE: RwLock<BTreeMap<String, PathBuf>> = RwLock::new(BTreeMap::new());
/// URLs being downloaded or that failed, so they aren't requested again this session.
static REQUESTED: RwLock<BTreeSet<String>> = RwLock::new(BTreeSet::new());

pub fn path(url: &str) -> Option<PathBuf> {
    CACHE.read().ok()?.get(url).cloned()
}

fn cache_file(url: &str, svg: bool) -> Option<PathBuf> {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    url.hash(&mut hasher);
    let dir = dirs::cache_dir()?.join("ultira/avatars");
    Some(dir.join(format!("{:016x}.{}", hasher.finish(), if svg { "svg" } else { "png" })))
}

impl Hub {
    /// Every avatar URL on screen-relevant data: you, tickets, the open ticket, pull requests.
    fn avatar_urls(&self) -> Vec<String> {
        let mut urls: Vec<String> = Vec::new();
        urls.extend(self.me.iter().filter_map(|m| m.avatar.clone()));
        urls.extend(self.issues.iter().filter_map(|i| i.assignee.as_ref()?.avatar.clone()));
        if let Some(issue) = &self.issue {
            urls.extend(issue.summary.assignee.iter().chain(issue.reporter.iter()).filter_map(|u| u.avatar.clone()));
            urls.extend(issue.comments.iter().filter_map(|c| c.author.as_ref()?.avatar.clone()));
        }
        for found in [&self.prs, &self.mine, &self.reviewing] {
            for pr in &found.pull_requests {
                urls.extend(pr.author_avatar.clone());
                urls.extend(pr.reviewers.iter().filter_map(|r| r.avatar.clone()));
            }
        }
        urls
    }

    /// Downloads avatars that aren't cached yet; the UI re-renders when they arrive.
    pub(crate) fn fetch_avatars(&mut self, cx: &mut Context<Self>) {
        let mut wanted: Vec<String> = Vec::new();
        {
            let Ok(mut requested) = REQUESTED.write() else { return };
            for url in self.avatar_urls() {
                if path(&url).is_none() && requested.insert(url.clone()) {
                    wanted.push(url);
                }
            }
        }
        if wanted.is_empty() {
            return;
        }
        let jira = self.jira.clone();
        let forges = self.forges.clone();
        self.background(
            cx,
            move || {
                let mut done = Vec::new();
                for url in wanted {
                    // Already on disk from an earlier session?
                    if let Some(existing) = [cache_file(&url, false), cache_file(&url, true)].into_iter().flatten().find(|p| p.exists()) {
                        done.push((url, existing));
                        continue;
                    }
                    let bytes = match &jira {
                        Some(jira) if url.contains("atlassian") || url.contains("gravatar") => jira.fetch_image(&url),
                        _ => forges.fetch_image(&url),
                    };
                    let Ok(bytes) = bytes else { continue };
                    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(256)]).to_lowercase();
                    let svg = head.contains("<svg");
                    let Some(file) = cache_file(&url, svg) else { continue };
                    if std::fs::create_dir_all(file.parent().unwrap_or(&file)).is_ok() && std::fs::write(&file, &bytes).is_ok() {
                        done.push((url, file));
                    }
                }
                done
            },
            |_, done, cx| {
                if let Ok(mut cache) = CACHE.write() {
                    cache.extend(done);
                }
                cx.notify();
            },
        );
    }
}
