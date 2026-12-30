//! Source history for documentation-feedback deliveries and line attribution.
//!
//! After a sync, the change descriptions made since the source's last sync
//! reference are scanned for `Lekton-Delivery: lkd_…` lines. The history comes
//! from a [`HistoryProvider`], so a folder that is not a git repository, or a
//! machine without `git`, still syncs documents.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};

use crate::api::SyncReference;
use crate::config::{HistoryConfig, HistoryProviderKind};
use crate::models::DocumentInfo;
use crate::provenance::{Attribution, Change, Source, Span, Update};

/// Commit trailer key carrying a delivery id.
const DELIVERY_TRAILER: &str = "Lekton-Delivery";
/// Commits read when the last sync reference is unknown.
pub const DEFAULT_MAX_SCAN: usize = 100;
const GIT_COMMIT: &str = "git-commit";

pub trait HistoryProvider {
    /// Where the history stands now.
    fn current(&self) -> Result<SyncReference>;

    fn attribution_snapshot(&self) -> Result<SyncReference>;
    fn attribute(&self, snapshot: &SyncReference, doc: &DocumentInfo) -> Result<Attribution>;

    /// Change descriptions made after `since`, or the last `max_scan` ones
    /// when `since` is unknown to this history.
    fn descriptions_since(
        &self,
        since: Option<&SyncReference>,
        max_scan: usize,
    ) -> Result<Vec<String>>;
}

/// Pick the provider set in `.lekton.yml`. `None` means no history is read.
///
/// Without an explicit provider, git is used when available; otherwise this
/// warns and reads no history. An explicit `git` that cannot be used fails, so
/// a misconfigured pipeline does not silently stop completing deliveries.
pub fn select(config: &HistoryConfig, root: &Path) -> Result<Option<Box<dyn HistoryProvider>>> {
    match config.provider {
        Some(HistoryProviderKind::Off) => Ok(None),
        Some(HistoryProviderKind::Git) => match GitHistory::open(root) {
            Some(git) => Ok(Some(Box::new(git))),
            None => bail!(
                "history.provider is 'git' in .lekton.yml, but {} is not a git working tree \
                 or git is not installed. Use the lekton-sync-ci image, install git, or set \
                 history.provider to 'none'.",
                root.display()
            ),
        },
        None => match GitHistory::open(root) {
            Some(git) => Ok(Some(Box::new(git))),
            None => {
                eprintln!(
                    "Warning: {} is not a git working tree or git is not installed; \
                     documentation feedback deliveries will not be completed. \
                     Set history.provider to 'none' in .lekton.yml to silence this.",
                    root.display()
                );
                Ok(None)
            }
        },
    }
}

/// Build the sync summary and its ingest payload from the same pinned revision.
pub fn collect_attribution(
    enabled: Option<bool>,
    history: Option<&dyn HistoryProvider>,
    docs: &HashMap<String, DocumentInfo>,
) -> HashMap<String, Update> {
    match enabled {
        None => return HashMap::new(),
        Some(false) => {
            return docs
                .keys()
                .cloned()
                .map(|path| (path, Update::Clear))
                .collect()
        }
        Some(true) => {}
    }
    if docs.is_empty() {
        return HashMap::new();
    }
    let Some(history) = history else {
        eprintln!("Warning: source attribution is unavailable without a history provider");
        return HashMap::new();
    };
    let snapshot = match history.attribution_snapshot() {
        Ok(snapshot) => snapshot,
        Err(error) => {
            eprintln!("Warning: source attribution is unavailable: {error}");
            return HashMap::new();
        }
    };
    docs.iter()
        .filter_map(|(path, doc)| match history.attribute(&snapshot, doc) {
            Ok(attribution) => Some((path.clone(), Update::Replace { attribution })),
            Err(error) => {
                eprintln!("Warning: no source attribution for '{path}': {error}");
                None
            }
        })
        .collect()
}

/// Every delivery id named by a `Lekton-Delivery:` line, in any description.
pub fn delivery_ids(descriptions: &[String]) -> BTreeSet<String> {
    descriptions
        .iter()
        .flat_map(|text| text.lines())
        .filter_map(|line| {
            let (key, value) = line.trim().split_once(':')?;
            let value = value.trim();
            let hex = value.strip_prefix("lkd_")?;
            (key.trim().eq_ignore_ascii_case(DELIVERY_TRAILER)
                && hex.len() == 32
                && hex.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| value.to_ascii_lowercase())
        })
        .collect()
}

/// Reads history through the `git` binary.
pub struct GitHistory {
    dir: PathBuf,
}

impl GitHistory {
    /// `None` when `git` is missing or `dir` is not in a working tree with a
    /// commit.
    pub fn open(dir: &Path) -> Option<Self> {
        let git = Self {
            dir: dir.to_path_buf(),
        };
        git.run(&["rev-parse", "--verify", "--quiet", "HEAD"])
            .ok()
            .map(|_| git)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new("git");
        command.args(args).current_dir(&self.dir);
        command
    }

    fn run(&self, args: &[&str]) -> Result<String> {
        let out = self
            .command(args)
            .output()
            .with_context(|| format!("Failed to run git {}", args.join(" ")))?;
        if !out.status.success() {
            bail!(
                "git {} failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// The commit, when it names one in the history behind `HEAD`.
    fn ancestor<'a>(&self, reference: &'a SyncReference) -> Option<&'a str> {
        let sha = reference.value.as_str();
        // The value comes from the server: only a bare hex id reaches git.
        let is_sha = (4..=64).contains(&sha.len()) && sha.bytes().all(|b| b.is_ascii_hexdigit());
        if reference.kind != GIT_COMMIT || !is_sha {
            return None;
        }
        self.command(&["merge-base", "--is-ancestor", sha, "HEAD"])
            .output()
            .ok()?
            .status
            .success()
            .then_some(sha)
    }
}

impl HistoryProvider for GitHistory {
    fn current(&self) -> Result<SyncReference> {
        Ok(SyncReference {
            kind: GIT_COMMIT.into(),
            value: self.run(&["rev-parse", "HEAD"])?.trim().to_string(),
        })
    }

    fn attribution_snapshot(&self) -> Result<SyncReference> {
        if self.run(&["rev-parse", "--is-shallow-repository"])?.trim() == "true" {
            bail!("Git checkout is shallow; fetch the full history to attribute lines");
        }
        self.current()
    }

    fn attribute(&self, snapshot: &SyncReference, doc: &DocumentInfo) -> Result<Attribution> {
        let revision = &snapshot.value;
        if snapshot.kind != GIT_COMMIT
            || !matches!(revision.len(), 40 | 64)
            || !revision.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            bail!("Invalid Git attribution snapshot");
        }
        let blob = format!("{revision}:{}", doc.source_path);
        let source = self.run(&["show", &blob])?;
        let (_, committed_body) = crate::front_matter::parse_front_matter(&source);
        if committed_body.ends_with('\n') != doc.content.ends_with('\n')
            || !committed_body.lines().eq(doc.content.lines())
            || doc.content.lines().count() != doc.rewritten_content.lines().count()
        {
            bail!("the imported body does not match the Git snapshot's lines");
        }

        let prefix = &source[..source.len() - committed_body.len()];
        let first = prefix.bytes().filter(|byte| *byte == b'\n').count() + 1;
        let last = first + committed_body.lines().count();
        let blame = self.run(&[
            "--literal-pathspecs",
            "blame",
            "--line-porcelain",
            revision,
            "--",
            &doc.source_path,
        ])?;
        parse_attribution(revision, &blame, first, last)
    }

    fn descriptions_since(
        &self,
        since: Option<&SyncReference>,
        max_scan: usize,
    ) -> Result<Vec<String>> {
        let range;
        let limit;
        let args: Vec<&str> = match since.and_then(|r| self.ancestor(r)) {
            Some(sha) => {
                range = format!("{sha}..HEAD");
                vec!["log", "--format=%B%x00", &range]
            }
            None => {
                if let Some(reference) = since {
                    eprintln!(
                        "Warning: the last sync reference {} {} is not in the local history \
                         (shallow clone?); scanning the last {max_scan} commits. Fetch \
                         enough history to cover the commits between two syncs.",
                        reference.kind, reference.value
                    );
                }
                limit = format!("--max-count={max_scan}");
                vec!["log", "--format=%B%x00", &limit, "HEAD"]
            }
        };
        Ok(self
            .run(&args)?
            .split('\0')
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
            .collect())
    }
}

fn parse_attribution(
    revision: &str,
    blame: &str,
    first: usize,
    last: usize,
) -> Result<Attribution> {
    let mut result = Attribution {
        source: Source::Git {
            revision: revision.to_owned(),
        },
        authors: Vec::new(),
        changes: Vec::new(),
        spans: Vec::new(),
    };
    let mut authors = HashMap::new();
    let mut changes = HashMap::new();
    let mut lines = blame.lines();
    let mut next = first;
    while let Some(header) = lines.next() {
        let mut fields = header.split_whitespace();
        let commit = fields.next().context("missing Git blame revision")?;
        let final_line: usize = fields.nth(1).context("missing Git blame line")?.parse()?;
        let mut author = None;
        for field in lines.by_ref() {
            if field.starts_with('\t') {
                break;
            }
            if let Some(name) = field.strip_prefix("author ") {
                author = Some(name.trim());
            }
        }
        if !(first..last).contains(&final_line) {
            continue;
        }
        if final_line != next
            || commit.len() != revision.len()
            || !commit.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            bail!("Git blame did not match the imported body");
        }
        next += 1;
        let name = author
            .filter(|name| {
                !name.is_empty() && name.len() <= 256 && !name.chars().any(char::is_control)
            })
            .context("missing or invalid Git author name")?;
        let change = *changes.entry(commit).or_insert_with(|| {
            let author = *authors.entry(name).or_insert_with(|| {
                let index = result.authors.len() as u32;
                result.authors.push(name.to_owned());
                index
            });
            let index = result.changes.len() as u32;
            result.changes.push(Change {
                revision: commit.to_owned(),
                author,
            });
            index
        });

        let from = u32::try_from(final_line - first + 1)?;
        match result.spans.last_mut() {
            Some(span) if span.change == change => span.to = from + 1,
            _ => result.spans.push(Span {
                from,
                to: from + 1,
                change,
            }),
        }
        if result.spans.len() > 20_000 {
            bail!("the attribution exceeds Lekton's limit of 20,000 intervals");
        }
    }
    if next != last {
        bail!("Git blame did not cover the whole imported body");
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "lkd_0123456789abcdef0123456789abcdef";
    const B: &str = "lkd_fedcba9876543210fedcba9876543210";

    #[test]
    fn delivery_ids_are_read_from_any_line_of_any_description() {
        let descriptions = vec![
            format!("docs: fix\n\nLekton-Delivery: {A}\nSigned-off-by: x"),
            format!("Squash\n\n* first\n  lekton-delivery:{B}\n* again\nLekton-Delivery: {A}"),
            "Lekton-Delivery: lkd_short\nOther: lkd_0123456789abcdef0123456789abcdef".into(),
        ];
        assert_eq!(
            delivery_ids(&descriptions).into_iter().collect::<Vec<_>>(),
            vec![A.to_string(), B.to_string()]
        );
    }

    fn git(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    fn commit(dir: &Path, message: &str) {
        git(dir, &["commit", "--allow-empty", "-q", "-m", message]);
    }

    #[test]
    fn git_reads_since_the_last_reference_or_the_last_commits() {
        if Command::new("git").arg("--version").output().is_err() {
            eprintln!("git not installed; skipping");
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        assert!(GitHistory::open(dir).is_none());
        git(dir, &["init", "-q"]);
        assert!(GitHistory::open(dir).is_none(), "no commit yet");

        commit(dir, &format!("one\n\nLekton-Delivery: {A}"));
        let history = GitHistory::open(dir).unwrap();
        let first = history.current().unwrap();
        assert_eq!(first.kind, "git-commit");
        commit(dir, &format!("two\n\nLekton-Delivery: {B}"));
        commit(dir, "three");

        let since_first = history.descriptions_since(Some(&first), 100).unwrap();
        assert_eq!(since_first.len(), 2);
        assert_eq!(delivery_ids(&since_first).len(), 1);
        let current = history.current().unwrap();
        assert!(history
            .descriptions_since(Some(&current), 100)
            .unwrap()
            .is_empty());

        // Unknown, foreign or unsafe references fall back to the last commits.
        for since in [
            None,
            Some(SyncReference {
                kind: "git-commit".into(),
                value: "deadbeef".into(),
            }),
            Some(SyncReference {
                kind: "svn-revision".into(),
                value: first.value.clone(),
            }),
            Some(SyncReference {
                kind: "git-commit".into(),
                value: "--all".into(),
            }),
        ] {
            assert_eq!(
                history.descriptions_since(since.as_ref(), 2).unwrap().len(),
                2
            );
        }
    }

    #[test]
    fn blame_maps_committed_body_lines_and_skips_unavailable_history() {
        if Command::new("git").arg("--version").output().is_err() {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        git(dir, &["init", "-q"]);
        // Keep CRLF in the committed blob as well as in the checkout.
        git(dir, &["config", "core.autocrlf", "false"]);
        let path = dir.join("guide.md");
        let front_matter = "\u{feff}---\r\nlekton-import: true\r\n---\r\n";
        std::fs::write(&path, format!("{front_matter}# Guide\r\n\r\nOld note")).unwrap();
        git(dir, &["add", "guide.md"]);
        git(
            dir,
            &[
                "commit",
                "-qm",
                "first",
                "--author",
                "Elena <elena@example.org>",
            ],
        );
        let history = GitHistory::open(dir).unwrap();
        let first = history.current().unwrap();

        std::fs::write(&path, format!("{front_matter}# Guide\r\n\r\nNew note")).unwrap();
        git(dir, &["add", "guide.md"]);
        git(
            dir,
            &[
                "commit",
                "-qm",
                "edit",
                "--author",
                "Marco <marco@example.org>",
            ],
        );
        let second = history.attribution_snapshot().unwrap();
        let config = crate::config::LektonConfig::default();
        let docs = crate::scan::scan_documents(dir, dir, &config, false).unwrap();
        let updates = collect_attribution(Some(true), Some(&history), &docs);
        let Update::Replace { attribution } = &updates["guide.md"] else {
            panic!("expected attribution");
        };
        assert_eq!(attribution.authors, ["Elena", "Marco"]);
        assert_eq!(attribution.changes[0].revision, first.value);
        assert_eq!(attribution.changes[1].revision, second.value);
        assert_eq!((attribution.spans[0].from, attribution.spans[0].to), (1, 3));
        assert_eq!((attribution.spans[1].from, attribution.spans[1].to), (3, 4));
        assert!(collect_attribution(None, Some(&history), &docs).is_empty());
        assert!(matches!(
            collect_attribution(Some(false), None, &docs)["guide.md"],
            Update::Clear
        ));

        commit(dir, "unrelated");
        let new = collect_attribution(Some(true), Some(&history), &docs);
        assert_eq!(
            serde_json::to_value(updates["guide.md"].check()).unwrap(),
            serde_json::to_value(new["guide.md"].check()).unwrap(),
        );

        std::fs::write(&path, format!("{front_matter}# Guide\r\n\r\nUncommitted")).unwrap();
        std::fs::write(dir.join("new.md"), format!("{front_matter}# New")).unwrap();
        let docs = crate::scan::scan_documents(dir, dir, &config, false).unwrap();
        assert_eq!(docs.len(), 2);
        assert!(collect_attribution(Some(true), Some(&history), &docs).is_empty());

        let checkout = tempfile::tempdir().unwrap();
        git(
            checkout.path(),
            &[
                "clone",
                "-q",
                "--depth=1",
                &format!("file://{}", dir.display()),
                ".",
            ],
        );
        let shallow = GitHistory::open(checkout.path()).unwrap();
        assert!(shallow.attribution_snapshot().is_err());
    }

    #[test]
    fn explicit_git_fails_where_the_default_falls_back() {
        let tmp = tempfile::tempdir().unwrap();
        let explicit = HistoryConfig {
            provider: Some(HistoryProviderKind::Git),
            ..Default::default()
        };
        assert!(select(&explicit, tmp.path()).is_err());
        assert!(select(&HistoryConfig::default(), tmp.path())
            .unwrap()
            .is_none());
        let off = HistoryConfig {
            provider: Some(HistoryProviderKind::Off),
            ..Default::default()
        };
        assert!(select(&off, tmp.path()).unwrap().is_none());
    }
}
