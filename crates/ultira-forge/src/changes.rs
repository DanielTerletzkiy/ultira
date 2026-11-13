//! What a pull request changes, file by file: the list with +/- counts, and each file's unified
//! diff with its hunks. Read-only, for the PR page.
//!
//! Bitbucket Cloud lists files with `/diffstat` and gives the whole diff as text with `/diff`;
//! Bitbucket Data Center lists them with `/changes` (no counts) and gives one file's diff as JSON
//! with `/diff/{path}`; GitHub's `/pulls/{n}/files` has both, each file's diff as a patch.

use anyhow::Result;
use serde_json::Value;

use crate::http::{self, encode};
use crate::{Forges, Provider, PullRequest};

/// Files whose diff has more lines than this are folded until asked for ("Show anyway").
pub const LARGE_DIFF_LINES: usize = 600;
/// A whole diff is read up to this size; the rest is left out (and said so).
const MAX_DIFF_BYTES: u64 = 8 * 1024 * 1024;
/// Pages of a file list read at most (GitHub: 100 files a page, 3000 at most anyway).
const FILE_PAGES: usize = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
}

impl FileStatus {
    pub fn label(self) -> &'static str {
        match self {
            FileStatus::Added => "added",
            FileStatus::Modified => "modified",
            FileStatus::Deleted => "deleted",
            FileStatus::Renamed => "renamed",
            FileStatus::Copied => "copied",
        }
    }
}

/// One changed file, as the file list has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFile {
    pub path: String,
    /// Where a renamed or copied file came from.
    pub old_path: Option<String>,
    pub status: FileStatus,
    /// Lines added and removed; `None` where the list doesn't count them (Data Center), until
    /// the file's diff is in.
    pub added: Option<u32>,
    pub removed: Option<u32>,
    pub binary: bool,
    /// GitHub's patch of the file, when it gives one (not for binary or very large files).
    pub patch: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Context,
    Added,
    Removed,
    /// `\ No newline at end of file`.
    Note,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: LineKind,
    /// The line's number before and after (none for a line only on the other side).
    pub old: Option<u32>,
    pub new: Option<u32>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    /// `@@ -12,7 +12,9 @@ fn name`, as the diff has it.
    pub header: String,
    pub lines: Vec<DiffLine>,
}

/// One file's diff.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FileDiff {
    pub path: String,
    pub old_path: Option<String>,
    pub binary: bool,
    pub hunks: Vec<Hunk>,
    /// Why the diff isn't shown although the file changed ("too large for GitHub to show").
    pub omitted: Option<String>,
}

impl FileDiff {
    /// Lines in all hunks, headers left out.
    pub fn line_count(&self) -> usize {
        self.hunks.iter().map(|h| h.lines.len()).sum()
    }

    pub fn is_large(&self) -> bool {
        self.line_count() > LARGE_DIFF_LINES
    }

    /// Lines added and removed.
    pub fn counts(&self) -> (u32, u32) {
        let count = |kind| self.hunks.iter().flat_map(|h| &h.lines).filter(|l| l.kind == kind).count() as u32;
        (count(LineKind::Added), count(LineKind::Removed))
    }
}

/// `@@ -a,b +c,d @@`: where the hunk starts on each side (1 when missing or 0).
fn hunk_starts(header: &str) -> Option<(u32, u32)> {
    let inner = header.strip_prefix("@@ ")?;
    let inner = &inner[..inner.find(" @@")?];
    let mut parts = inner.split_whitespace();
    let start = |part: Option<&str>, sign: char| -> Option<u32> { part?.strip_prefix(sign)?.split(',').next()?.parse().ok() };
    Some((start(parts.next(), '-')?, start(parts.next(), '+')?))
}

/// The hunks of one file's unified diff (GitHub's patch, or the part of a git diff after its
/// `+++` line). Lines before the first hunk header are skipped.
pub fn parse_hunks(patch: &str) -> Vec<Hunk> {
    let mut hunks: Vec<Hunk> = Vec::new();
    let (mut old, mut new) = (0u32, 0u32);
    for line in patch.lines() {
        if line.starts_with("@@") {
            let (o, n) = hunk_starts(line).unwrap_or((1, 1));
            (old, new) = (o, n);
            hunks.push(Hunk { header: line.to_string(), lines: Vec::new() });
            continue;
        }
        let Some(hunk) = hunks.last_mut() else { continue };
        let (kind, text) = match line.chars().next() {
            Some('+') => (LineKind::Added, &line[1..]),
            Some('-') => (LineKind::Removed, &line[1..]),
            Some(' ') => (LineKind::Context, &line[1..]),
            Some('\\') => (LineKind::Note, line.trim_start_matches('\\').trim()),
            // An empty context line whose space was stripped (some tools do).
            None => (LineKind::Context, ""),
            Some(_) => (LineKind::Context, line),
        };
        let (o, n) = match kind {
            LineKind::Added => (None, Some(new)),
            LineKind::Removed => (Some(old), None),
            LineKind::Context => (Some(old), Some(new)),
            LineKind::Note => (None, None),
        };
        match kind {
            LineKind::Added => new += 1,
            LineKind::Removed => old += 1,
            LineKind::Context => {
                old += 1;
                new += 1;
            }
            LineKind::Note => {}
        }
        hunk.lines.push(DiffLine { kind, old: o, new: n, text: text.to_string() });
    }
    hunks
}

/// A path from a `---`/`+++` line: `a/src/x.ts` → `src/x.ts`; `/dev/null` → `None`.
fn header_path(rest: &str) -> Option<String> {
    let rest = rest.split('\t').next().unwrap_or(rest).trim();
    if rest == "/dev/null" {
        return None;
    }
    let rest = rest.trim_matches('"');
    Some(rest.strip_prefix("a/").or_else(|| rest.strip_prefix("b/")).unwrap_or(rest).to_string())
}

/// A whole git diff (`diff --git …` sections, as Bitbucket Cloud's `/diff` gives it), one
/// [`FileDiff`] per file in the order they come.
pub fn parse_git_diff(text: &str) -> Vec<FileDiff> {
    let mut files: Vec<FileDiff> = Vec::new();
    let mut body = String::new();
    let flush = |files: &mut Vec<FileDiff>, body: &mut String| {
        if let Some(file) = files.last_mut() {
            file.hunks = parse_hunks(body);
        }
        body.clear();
    };
    let mut in_hunks = false;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            flush(&mut files, &mut body);
            in_hunks = false;
            // `a/x b/x`: the new path is after the last " b/" (paths may hold spaces).
            let path = rest.rfind(" b/").map(|i| rest[i + 3..].to_string()).unwrap_or_else(|| rest.to_string());
            let old = rest.strip_prefix("a/").and_then(|r| r.rfind(" b/").map(|i| r[..i].to_string()));
            files.push(FileDiff { old_path: old.filter(|o| *o != path), path, ..FileDiff::default() });
            continue;
        }
        let Some(file) = files.last_mut() else { continue };
        if in_hunks {
            body.push_str(line);
            body.push('\n');
            continue;
        }
        if line.starts_with("@@") {
            in_hunks = true;
            body.push_str(line);
            body.push('\n');
        } else if let Some(rest) = line.strip_prefix("+++ ") {
            if let Some(path) = header_path(rest) {
                file.path = path;
            }
        } else if let Some(rest) = line.strip_prefix("--- ") {
            match header_path(rest) {
                Some(old) if old != file.path => file.old_path = Some(old),
                _ => {}
            }
        } else if let Some(from) = line.strip_prefix("rename from ") {
            file.old_path = Some(from.to_string());
        } else if let Some(to) = line.strip_prefix("rename to ") {
            file.path = to.to_string();
        } else if line.starts_with("Binary files ") || line.starts_with("GIT binary patch") {
            file.binary = true;
        }
    }
    flush(&mut files, &mut body);
    files
}

/// The files of a git diff as a file list, counted from their hunks.
pub fn files_of(diffs: &[FileDiff]) -> Vec<ChangedFile> {
    diffs
        .iter()
        .map(|d| {
            let (added, removed) = d.counts();
            ChangedFile { path: d.path.clone(), old_path: d.old_path.clone(), status: FileStatus::Modified, added: Some(added), removed: Some(removed), binary: d.binary, patch: None }
        })
        .collect()
}

/// Bitbucket Cloud's `/diffstat` page.
pub fn parse_cloud_diffstat(page: &Value) -> Vec<ChangedFile> {
    page["values"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| {
            let new = v["new"]["path"].as_str().map(str::to_string);
            let old = v["old"]["path"].as_str().map(str::to_string);
            let status = match v["status"].as_str().unwrap_or_default() {
                "added" => FileStatus::Added,
                "removed" => FileStatus::Deleted,
                "renamed" => FileStatus::Renamed,
                _ => FileStatus::Modified,
            };
            let path = new.clone().or_else(|| old.clone())?;
            let old_path = if status == FileStatus::Renamed { old } else { None };
            let count = |key: &str| v[key].as_u64().map(|n| n as u32);
            Some(ChangedFile { path, old_path, status, added: count("lines_added"), removed: count("lines_removed"), binary: false, patch: None })
        })
        .collect()
}

/// Bitbucket Data Center's `/changes` page (paths and kinds, no counts).
pub fn parse_server_changes(page: &Value) -> Vec<ChangedFile> {
    page["values"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| {
            let path = v["path"]["toString"].as_str()?.to_string();
            let status = match v["type"].as_str().unwrap_or_default() {
                "ADD" => FileStatus::Added,
                "DELETE" => FileStatus::Deleted,
                "MOVE" => FileStatus::Renamed,
                "COPY" => FileStatus::Copied,
                _ => FileStatus::Modified,
            };
            let old_path = v["srcPath"]["toString"].as_str().map(str::to_string).filter(|o| *o != path);
            Some(ChangedFile { path, old_path, status, added: None, removed: None, binary: false, patch: None })
        })
        .collect()
}

/// Bitbucket Data Center's JSON diff (`/diff/{path}`): its files, hunks and segments.
pub fn parse_server_diff(v: &Value) -> Vec<FileDiff> {
    v["diffs"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|d| {
            let path = d["destination"]["toString"].as_str().or(d["source"]["toString"].as_str()).unwrap_or_default().to_string();
            let old_path = d["source"]["toString"].as_str().map(str::to_string).filter(|o| *o != path && !path.is_empty());
            let hunks = d["hunks"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|h| {
                    let n = |key: &str| h[key].as_u64().unwrap_or(0);
                    let context = h["context"].as_str().map(|c| format!(" {c}")).unwrap_or_default();
                    let header = format!("@@ -{},{} +{},{} @@{context}", n("sourceLine"), n("sourceSpan"), n("destinationLine"), n("destinationSpan"));
                    let mut lines = Vec::new();
                    for segment in h["segments"].as_array().into_iter().flatten() {
                        let kind = match segment["type"].as_str() {
                            Some("ADDED") => LineKind::Added,
                            Some("REMOVED") => LineKind::Removed,
                            _ => LineKind::Context,
                        };
                        for line in segment["lines"].as_array().into_iter().flatten() {
                            let num = |key: &str| line[key].as_u64().map(|n| n as u32);
                            let (old, new) = match kind {
                                LineKind::Added => (None, num("destination")),
                                LineKind::Removed => (num("source"), None),
                                _ => (num("source"), num("destination")),
                            };
                            lines.push(DiffLine { kind, old, new, text: line["line"].as_str().unwrap_or_default().to_string() });
                        }
                        if segment["truncated"].as_bool() == Some(true) {
                            lines.push(DiffLine { kind: LineKind::Note, old: None, new: None, text: "Bitbucket cut this part short".into() });
                        }
                    }
                    Hunk { header, lines }
                })
                .collect();
            let binary = d["binary"].as_bool().unwrap_or(false);
            let omitted = (d["truncated"].as_bool() == Some(true)).then(|| "Bitbucket cut this diff short: open it there for the rest".to_string());
            FileDiff { path, old_path, binary, hunks, omitted }
        })
        .collect()
}

/// GitHub's `/pulls/{n}/files` page.
pub fn parse_github_files(page: &Value) -> Vec<ChangedFile> {
    page.as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| {
            let path = v["filename"].as_str()?.to_string();
            let status = match v["status"].as_str().unwrap_or_default() {
                "added" => FileStatus::Added,
                "removed" => FileStatus::Deleted,
                "renamed" => FileStatus::Renamed,
                "copied" => FileStatus::Copied,
                _ => FileStatus::Modified,
            };
            let count = |key: &str| v[key].as_u64().map(|n| n as u32);
            let patch = v["patch"].as_str().map(str::to_string);
            // No patch for a file that changed lines: GitHub found it too large, or it's binary.
            let changes = v["changes"].as_u64().unwrap_or(0);
            let binary = patch.is_none() && changes == 0 && status != FileStatus::Renamed;
            Some(ChangedFile { path, old_path: v["previous_filename"].as_str().map(str::to_string), status, added: count("additions"), removed: count("deletions"), binary, patch })
        })
        .collect()
}

/// A GitHub file's diff, from its patch.
pub fn github_file_diff(file: &ChangedFile) -> FileDiff {
    let hunks = file.patch.as_deref().map(parse_hunks).unwrap_or_default();
    let omitted = (file.patch.is_none() && !file.binary && file.added.unwrap_or(0) + file.removed.unwrap_or(0) > 0).then(|| "GitHub doesn't show this diff: it is too large".to_string());
    FileDiff { path: file.path.clone(), old_path: file.old_path.clone(), binary: file.binary, hunks, omitted }
}

impl Forges {
    /// The files the PR changes, in the provider's order.
    pub fn pr_files(&self, pr: &PullRequest) -> Result<Vec<ChangedFile>> {
        match pr.provider {
            Provider::BitbucketCloud => {
                let client = self.bitbucket_cloud.as_ref().ok_or_else(|| not_connected(pr))?;
                let agent = http::agent();
                let mut url = Some(format!("{}/diffstat?pagelen=100", cloud_api(pr)));
                let mut files = Vec::new();
                for _ in 0..FILE_PAGES {
                    let Some(next) = url.take() else { break };
                    let page = http::get(&agent, &next, client.auth_header())?;
                    files.extend(parse_cloud_diffstat(&page));
                    url = page["next"].as_str().map(str::to_string);
                }
                Ok(files)
            }
            Provider::BitbucketServer => {
                let client = self.bitbucket_server.as_ref().ok_or_else(|| not_connected(pr))?;
                let agent = http::agent();
                let mut files = Vec::new();
                let mut start = 0;
                for _ in 0..FILE_PAGES {
                    let page = http::get(&agent, &format!("{}{}/changes?limit=500&start={start}", client.base(), server_path(pr)), client.auth_header())?;
                    files.extend(parse_server_changes(&page));
                    match page["nextPageStart"].as_u64().filter(|_| page["isLastPage"].as_bool() == Some(false)) {
                        Some(next) => start = next,
                        None => break,
                    }
                }
                Ok(files)
            }
            Provider::GitHub => {
                let client = self.github.as_ref().ok_or_else(|| not_connected(pr))?;
                let agent = http::agent();
                let mut files = Vec::new();
                for n in 1..=FILE_PAGES {
                    let page = http::get(&agent, &format!("{}/repos/{}/pulls/{}/files?per_page=100&page={n}", crate::github::API, pr.repo, pr.number), client.auth_header())?;
                    let got = parse_github_files(&page);
                    let full = got.len() == 100;
                    files.extend(got);
                    if !full {
                        break;
                    }
                }
                Ok(files)
            }
        }
    }

    /// The diffs of `wanted` (files of [`Forges::pr_files`]). Bitbucket Cloud has only the whole
    /// diff, so it answers with every file's, more than asked for; GitHub's are in the file list
    /// already; Data Center asks for each file.
    pub fn file_diffs(&self, pr: &PullRequest, wanted: &[ChangedFile]) -> Result<Vec<FileDiff>> {
        match pr.provider {
            Provider::BitbucketCloud => {
                let client = self.bitbucket_cloud.as_ref().ok_or_else(|| not_connected(pr))?;
                let (text, cut) = http::get_text(&format!("{}/diff", cloud_api(pr)), client.auth_header(), MAX_DIFF_BYTES)?;
                let mut diffs = parse_git_diff(&text);
                if cut && let Some(last) = diffs.last_mut() {
                    last.omitted = Some("The pull request's diff is too large to show in full: open it in Bitbucket for the rest".into());
                }
                Ok(diffs)
            }
            Provider::BitbucketServer => {
                let client = self.bitbucket_server.as_ref().ok_or_else(|| not_connected(pr))?;
                let agent = http::agent();
                let mut diffs = Vec::new();
                for file in wanted {
                    let path: Vec<String> = file.path.split('/').map(encode).collect();
                    let src = file.old_path.as_deref().map(|p| format!("&srcPath={}", encode(p))).unwrap_or_default();
                    let url = format!("{}{}/diff/{}?contextLines=3&withComments=false{src}", client.base(), server_path(pr), path.join("/"));
                    let v = http::get(&agent, &url, client.auth_header())?;
                    let mut got = parse_server_diff(&v);
                    if got.is_empty() {
                        got.push(FileDiff { path: file.path.clone(), old_path: file.old_path.clone(), ..FileDiff::default() });
                    }
                    // The file list's name for it, whatever the diff calls it.
                    for d in &mut got {
                        d.path = file.path.clone();
                    }
                    diffs.extend(got.into_iter().take(1));
                }
                Ok(diffs)
            }
            Provider::GitHub => Ok(wanted.iter().map(github_file_diff).collect()),
        }
    }
}

pub(crate) fn not_connected(pr: &PullRequest) -> anyhow::Error {
    anyhow::anyhow!("{} is not connected", pr.provider.label())
}

pub(crate) fn cloud_api(pr: &PullRequest) -> String {
    format!("{}/repositories/{}/pullrequests/{}", crate::bitbucket_cloud::API, pr.repo, pr.number)
}

pub(crate) fn server_path(pr: &PullRequest) -> String {
    let (project, repo) = pr.repo.split_once('/').unwrap_or_default();
    format!("/rest/api/latest/projects/{}/repos/{}/pull-requests/{}", encode(project), encode(repo), pr.number)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIT_DIFF: &str = "\
diff --git a/src/coupon.ts b/src/coupon.ts
index 3b18e51..a9c4f2e 100644
--- a/src/coupon.ts
+++ b/src/coupon.ts
@@ -10,4 +10,5 @@ export function apply(code: string) {
   const c = find(code);
-  if (!c) return null;
+  if (!c) throw new Unknown(code);
+  check(c);
   return c;
 }
diff --git a/assets/logo.png b/assets/logo.png
index 1111111..2222222 100644
Binary files a/assets/logo.png and b/assets/logo.png differ
diff --git a/old name.md b/new name.md
similarity index 90%
rename from old name.md
rename to new name.md
--- a/old name.md
+++ b/new name.md
@@ -1 +1 @@
-# Old
+# New
\\ No newline at end of file
diff --git a/gone.txt b/gone.txt
deleted file mode 100644
--- a/gone.txt
+++ /dev/null
@@ -1,2 +0,0 @@
-one
-two
";

    #[test]
    fn a_git_diff_splits_into_files_with_numbered_lines() {
        let files = parse_git_diff(GIT_DIFF);
        assert_eq!(files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["src/coupon.ts", "assets/logo.png", "new name.md", "gone.txt"]);
        let coupon = &files[0];
        assert_eq!(coupon.hunks.len(), 1);
        assert_eq!(coupon.hunks[0].header, "@@ -10,4 +10,5 @@ export function apply(code: string) {");
        let lines = &coupon.hunks[0].lines;
        assert_eq!(lines[0], DiffLine { kind: LineKind::Context, old: Some(10), new: Some(10), text: "  const c = find(code);".into() });
        assert_eq!(lines[1], DiffLine { kind: LineKind::Removed, old: Some(11), new: None, text: "  if (!c) return null;".into() });
        assert_eq!(lines[2], DiffLine { kind: LineKind::Added, old: None, new: Some(11), text: "  if (!c) throw new Unknown(code);".into() });
        assert_eq!(lines[3].new, Some(12));
        assert_eq!(lines[4], DiffLine { kind: LineKind::Context, old: Some(12), new: Some(13), text: "  return c;".into() });
        assert_eq!(coupon.counts(), (2, 1));
        assert!(files[1].binary && files[1].hunks.is_empty());
        assert_eq!(files[2].old_path.as_deref(), Some("old name.md"), "a rename keeps where it came from");
        assert_eq!(files[2].hunks[0].lines.last().unwrap().kind, LineKind::Note);
        assert_eq!(files[3].path, "gone.txt", "a deleted file keeps its name");
        assert_eq!(files[3].counts(), (0, 2));
    }

    #[test]
    fn a_patch_without_a_hunk_header_has_no_lines() {
        assert!(parse_hunks("just text\n+not a hunk").is_empty());
        let hunks = parse_hunks("@@ -0,0 +1,2 @@\n+a\n+b");
        assert_eq!(hunks[0].lines.iter().map(|l| l.new).collect::<Vec<_>>(), [Some(1), Some(2)]);
    }

    #[test]
    fn a_large_diff_is_folded() {
        let patch = format!("@@ -1,0 +1,{n} @@\n{}", "+x\n".repeat(LARGE_DIFF_LINES + 1), n = LARGE_DIFF_LINES + 1);
        let diff = FileDiff { hunks: parse_hunks(&patch), ..FileDiff::default() };
        assert!(diff.is_large());
        assert!(!FileDiff { hunks: parse_hunks("@@ -1 +1 @@\n-a\n+b"), ..FileDiff::default() }.is_large());
    }

    #[test]
    fn cloud_diffstat_lists_renames_with_their_old_name() {
        let page = serde_json::json!({ "values": [
            { "status": "modified", "lines_added": 3, "lines_removed": 1, "old": { "path": "a.ts" }, "new": { "path": "a.ts" } },
            { "status": "renamed", "lines_added": 0, "lines_removed": 0, "old": { "path": "b.ts" }, "new": { "path": "c.ts" } },
            { "status": "removed", "lines_added": 0, "lines_removed": 9, "old": { "path": "d.ts" }, "new": null },
        ]});
        let files = parse_cloud_diffstat(&page);
        assert_eq!(files[0].added, Some(3));
        assert_eq!((files[1].path.as_str(), files[1].old_path.as_deref(), files[1].status), ("c.ts", Some("b.ts"), FileStatus::Renamed));
        assert_eq!((files[2].path.as_str(), files[2].status, files[2].removed), ("d.ts", FileStatus::Deleted, Some(9)));
    }

    #[test]
    fn data_center_diffs_number_their_lines() {
        let v = serde_json::json!({ "diffs": [{
            "source": { "toString": "src/a.go" }, "destination": { "toString": "src/a.go" },
            "hunks": [{ "sourceLine": 4, "sourceSpan": 2, "destinationLine": 4, "destinationSpan": 2, "context": "func A()", "segments": [
                { "type": "CONTEXT", "lines": [{ "source": 4, "destination": 4, "line": "x := 1" }] },
                { "type": "REMOVED", "lines": [{ "source": 5, "destination": 5, "line": "return x" }] },
                { "type": "ADDED", "lines": [{ "source": 6, "destination": 5, "line": "return x + 1" }] },
            ]}],
        }]});
        let files = parse_server_diff(&v);
        assert_eq!(files[0].hunks[0].header, "@@ -4,2 +4,2 @@ func A()");
        let lines = &files[0].hunks[0].lines;
        assert_eq!((lines[1].old, lines[1].new), (Some(5), None));
        assert_eq!((lines[2].old, lines[2].new), (None, Some(5)));
        let changes = serde_json::json!({ "values": [{ "path": { "toString": "b" }, "srcPath": { "toString": "a" }, "type": "MOVE" }] });
        assert_eq!(parse_server_changes(&changes)[0].old_path.as_deref(), Some("a"));
    }

    #[test]
    fn github_files_without_a_patch_are_binary_or_too_large() {
        let page = serde_json::json!([
            { "filename": "a.rs", "status": "modified", "additions": 1, "deletions": 1, "changes": 2, "patch": "@@ -1 +1 @@\n-a\n+b" },
            { "filename": "logo.png", "status": "added", "additions": 0, "deletions": 0, "changes": 0 },
            { "filename": "dump.sql", "status": "modified", "additions": 90000, "deletions": 1, "changes": 90001 },
        ]);
        let files = parse_github_files(&page);
        assert_eq!(github_file_diff(&files[0]).counts(), (1, 1));
        assert!(files[1].binary);
        let big = github_file_diff(&files[2]);
        assert!(!big.binary && big.omitted.is_some());
    }
}
