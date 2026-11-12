//! Reviewing a pull request with whichever provider hosts it: take back a verdict, request
//! changes, comment and reply, decline, mark a draft ready. Approving and merging are in the
//! crate root.

use crate::{BuildState, Comment, Forges, Provider, PullRequest, Review};

/// Changes were requested, but the comment with the reason didn't post (Bitbucket takes the two
/// apart): the reason should go again as a plain comment, not as a second request.
#[derive(Debug)]
pub struct ReasonNotPosted(pub String);

impl std::fmt::Display for ReasonNotPosted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "changes are requested, but the reason didn't post: {}", self.0)
    }
}

impl std::error::Error for ReasonNotPosted {}

impl Forges {
    /// Takes back your verdict on the PR: `was` is your approval or your change request.
    pub fn withdraw(&self, pr: &PullRequest, was: Review) -> anyhow::Result<()> {
        match pr.provider {
            Provider::BitbucketCloud => self.bitbucket_cloud.as_ref().map(|c| c.withdraw(pr, was)),
            Provider::BitbucketServer => self.bitbucket_server.as_ref().map(|c| c.set_status(pr, "UNAPPROVED")),
            Provider::GitHub => self.github.as_ref().map(|c| c.dismiss(pr, was)),
        }
        .unwrap_or_else(|| not_connected(pr))
    }

    /// Requests changes as you, saying `why` (on Bitbucket in a comment right after, see
    /// [`ReasonNotPosted`]).
    pub fn request_changes(&self, pr: &PullRequest, why: &str) -> anyhow::Result<()> {
        match pr.provider {
            Provider::BitbucketCloud => self.bitbucket_cloud.as_ref().map(|c| c.request_changes(pr, why)),
            Provider::BitbucketServer => self.bitbucket_server.as_ref().map(|c| c.request_changes(pr, why)),
            Provider::GitHub => self.github.as_ref().map(|c| c.review(pr, "REQUEST_CHANGES", why)),
        }
        .unwrap_or_else(|| not_connected(pr))
    }

    /// Comments on the PR as you (on GitHub as a review that only comments).
    pub fn comment(&self, pr: &PullRequest, text: &str) -> anyhow::Result<()> {
        match pr.provider {
            Provider::BitbucketCloud => self.bitbucket_cloud.as_ref().map(|c| c.comment(pr, text, None)),
            Provider::BitbucketServer => self.bitbucket_server.as_ref().map(|c| c.comment(pr, text, None)),
            Provider::GitHub => self.github.as_ref().map(|c| c.review(pr, "COMMENT", text)),
        }
        .unwrap_or_else(|| not_connected(pr))
    }

    /// Answers `to` in its thread, or quoting it where comments have no threads.
    pub fn reply(&self, pr: &PullRequest, to: &Comment, text: &str) -> anyhow::Result<()> {
        let Some(thread) = to.thread else { return self.comment(pr, &quoted(to, text)) };
        match pr.provider {
            Provider::BitbucketCloud => self.bitbucket_cloud.as_ref().map(|c| c.comment(pr, text, Some(thread))),
            Provider::BitbucketServer => self.bitbucket_server.as_ref().map(|c| c.comment(pr, text, Some(thread))),
            Provider::GitHub => self.github.as_ref().map(|c| c.reply(pr, thread, text)),
        }
        .unwrap_or_else(|| not_connected(pr))
    }

    /// Declines the PR (GitHub: closes it). Its branch stays.
    pub fn decline(&self, pr: &PullRequest) -> anyhow::Result<()> {
        match pr.provider {
            Provider::BitbucketCloud => self.bitbucket_cloud.as_ref().map(|c| c.decline(pr)),
            Provider::BitbucketServer => self.bitbucket_server.as_ref().map(|c| c.decline(pr)),
            Provider::GitHub => self.github.as_ref().map(|c| c.close(pr)),
        }
        .unwrap_or_else(|| not_connected(pr))
    }

    /// Takes a draft out of draft, so its reviewers are asked.
    pub fn mark_ready(&self, pr: &PullRequest) -> anyhow::Result<()> {
        match pr.provider {
            Provider::BitbucketCloud => self.bitbucket_cloud.as_ref().map(|c| c.mark_ready(pr)),
            Provider::BitbucketServer => self.bitbucket_server.as_ref().map(|c| c.mark_ready(pr)),
            Provider::GitHub => self.github.as_ref().map(|c| c.mark_ready(pr)),
        }
        .unwrap_or_else(|| not_connected(pr))
    }
}

fn not_connected<T>(pr: &PullRequest) -> anyhow::Result<T> {
    anyhow::bail!("{} is not connected", pr.provider.label())
}

/// `text` under a quote of `to`, the way GitHub's "Quote reply" answers a comment.
pub(crate) fn quoted(to: &Comment, text: &str) -> String {
    let quote: Vec<String> = to.text.lines().map(|line| format!("> {line}").trim_end().to_string()).collect();
    format!("{}\n\n{text}", quote.join("\n"))
}

impl PullRequest {
    /// The build page to look at, or to re-run it there: a failed check first, then a stopped
    /// one, then one still running, then any.
    pub fn build_link(&self) -> Option<&str> {
        let with = |state: BuildState| self.checks.iter().filter(|c| c.state == state).find_map(|c| c.url.as_deref());
        with(BuildState::Failed).or_else(|| with(BuildState::Stopped)).or_else(|| with(BuildState::Running)).or_else(|| self.checks.iter().find_map(|c| c.url.as_deref()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Check;

    #[test]
    fn a_reply_without_a_thread_quotes_the_comment() {
        let to = Comment { author: "kim".into(), text: "Needs a test.\n\nFor DST.".into(), created: String::new(), thread: None, file: None, verdict: Some("Requested changes") };
        assert_eq!(quoted(&to, "Added one."), "> Needs a test.\n>\n> For DST.\n\nAdded one.", "the reviewer's words, not Ultira's label");
    }

    #[test]
    fn the_build_link_leads_to_what_needs_a_rerun() {
        let check = |name: &str, state, url: Option<&str>| Check { name: name.into(), state, url: url.map(str::to_string) };
        let mut pr = crate::tests::pr("https://x/1", crate::PrState::Open, "");
        assert_eq!(pr.build_link(), None);
        pr.checks = vec![check("lint", BuildState::Passed, Some("https://ci/lint")), check("e2e", BuildState::Running, Some("https://ci/e2e"))];
        assert_eq!(pr.build_link(), Some("https://ci/e2e"));
        pr.checks.push(check("unit", BuildState::Failed, None));
        assert_eq!(pr.build_link(), Some("https://ci/e2e"), "a failed check without a link leads nowhere");
        pr.checks.push(check("build", BuildState::Failed, Some("https://ci/build")));
        assert_eq!(pr.build_link(), Some("https://ci/build"));
    }
}
