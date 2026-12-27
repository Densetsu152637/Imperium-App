//! The saved site grants (`<data>/browser-sites.json`), written only by the daemon, and the
//! verdict for a page on them. The file is read for every judgement, so a revoked grant asks
//! again at once. A file that cannot be read refuses every site: nothing is assumed.

use std::path::PathBuf;
use std::sync::Mutex;

use imperium_policy::browser_sites::{blocked, covers, normalize_pattern, site_of};
use imperium_protocol::methods::browser_sites::{BrowserSiteDecision, BrowserSiteGrant};
use serde::{Deserialize, Serialize};

/// The grants file's name in the data folder.
pub const FILE_NAME: &str = "browser-sites.json";
const VERSION: u32 = 1;

/// Writers in this process take turns; the daemon is the only writer.
static WRITING: Mutex<()> = Mutex::new(());

#[derive(Debug, Default, Serialize, Deserialize)]
struct Stored {
    version: u32,
    #[serde(default)]
    migrated: bool,
    #[serde(default)]
    grants: Vec<BrowserSiteGrant>,
}

/// What the grants say about a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Not on a site, or a grant covers the use.
    Run,
    /// The user has to say: nothing covers the site, or only reading is granted.
    Ask,
    Refuse(String),
}

#[derive(Debug)]
pub struct SiteStore {
    path: PathBuf,
}

impl SiteStore {
    pub fn new(path: PathBuf) -> Self {
        SiteStore { path }
    }

    fn load(&self) -> Result<Stored, String> {
        let unreadable = || "the browser site grants file cannot be read".to_string();
        match std::fs::read(&self.path) {
            Ok(bytes) => {
                let stored: Stored = serde_json::from_slice(&bytes).map_err(|_| unreadable())?;
                if stored.version != VERSION {
                    return Err(unreadable());
                }
                Ok(stored)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Stored {
                version: VERSION,
                ..Stored::default()
            }),
            Err(_) => Err(unreadable()),
        }
    }

    fn save(&self, stored: &Stored) -> Result<(), String> {
        let failed = |_| "the browser site grants file cannot be written".to_string();
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(failed)?;
        }
        let temporary = self.path.with_extension("tmp");
        let bytes = serde_json::to_vec_pretty(stored)
            .map_err(|_| "the browser site grants cannot be written".to_string())?;
        std::fs::write(&temporary, bytes).map_err(failed)?;
        std::fs::rename(&temporary, &self.path).map_err(failed)
    }

    pub fn list(&self) -> Result<Vec<BrowserSiteGrant>, String> {
        Ok(self.load()?.grants)
    }

    /// Forgets the grant for exactly `pattern`; true when there was one.
    pub fn revoke(&self, pattern: &str) -> Result<bool, String> {
        let _turn = WRITING
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut stored = self.load()?;
        let before = stored.grants.len();
        stored.grants.retain(|grant| grant.pattern != pattern);
        let found = stored.grants.len() != before;
        if found {
            self.save(&stored)?;
        }
        Ok(found)
    }

    /// Saves "always" or "never" for a site, replacing what was saved for the same pattern.
    pub fn record(&self, pattern: &str, decision: BrowserSiteDecision) -> Result<(), String> {
        let _turn = WRITING
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut stored = self.load()?;
        stored.grants.retain(|grant| grant.pattern != pattern);
        stored.grants.push(BrowserSiteGrant {
            pattern: pattern.to_string(),
            decision,
            read_only: false,
            migrated: false,
        });
        self.save(&stored)
    }

    /// Once ever: the user's own `web.allow_domains` become read-only grants. Later edits of
    /// the setting add nothing.
    pub fn migrate(&self, allow_domains: &[String]) -> Result<(), String> {
        let _turn = WRITING
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut stored = self.load()?;
        if stored.migrated {
            return Ok(());
        }
        for pattern in allow_domains.iter().filter_map(|d| normalize_pattern(d)) {
            if stored.grants.iter().all(|grant| grant.pattern != pattern) {
                stored.grants.push(BrowserSiteGrant {
                    pattern,
                    decision: BrowserSiteDecision::Always,
                    read_only: true,
                    migrated: true,
                });
            }
        }
        stored.migrated = true;
        self.save(&stored)
    }

    /// The verdict for reading (`write` false) or acting on `url`, with `blocked_sites` from
    /// the settings.
    pub fn judge(&self, url: &str, write: bool, blocked_sites: &[String]) -> Verdict {
        let Some(site) = site_of(url) else {
            return Verdict::Run;
        };
        if blocked_sites.iter().any(|entry| blocked(entry, &site)) {
            return Verdict::Refuse(format!("{site} is a blocked site (browser.blocked_sites)"));
        }
        let grants = match self.load() {
            Ok(stored) => stored.grants,
            Err(error) => return Verdict::Refuse(error),
        };
        let covering: Vec<&BrowserSiteGrant> = grants
            .iter()
            .filter(|grant| covers(&grant.pattern, &site))
            .collect();
        if covering
            .iter()
            .any(|grant| grant.decision == BrowserSiteDecision::Deny)
        {
            return Verdict::Refuse(format!("the user said never to use {site}"));
        }
        let allowed = covering.iter().any(|grant| {
            grant.decision == BrowserSiteDecision::Always && !(write && grant.read_only)
        });
        if allowed { Verdict::Run } else { Verdict::Ask }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(name: &str) -> SiteStore {
        let dir = std::env::temp_dir().join(format!("imp-sites-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        SiteStore::new(dir.join(FILE_NAME))
    }

    #[test]
    fn migration_happens_once_and_grants_reading_only() {
        let sites = store("migrate");
        let allow = ["docs.rs".to_string(), "*.example.org".to_string()];
        sites.migrate(&allow).unwrap();
        let grants = sites.list().unwrap();
        assert_eq!(grants.len(), 2);
        assert!(grants.iter().all(|g| g.read_only && g.migrated));
        sites.migrate(&["later.test".to_string()]).unwrap();
        assert_eq!(sites.list().unwrap().len(), 2);
        assert_eq!(sites.judge("https://docs.rs/x", false, &[]), Verdict::Run);
        assert_eq!(sites.judge("https://docs.rs/x", true, &[]), Verdict::Ask);
        sites
            .record("docs.rs", BrowserSiteDecision::Always)
            .unwrap();
        assert_eq!(sites.judge("https://docs.rs/x", true, &[]), Verdict::Run);
    }

    #[test]
    fn an_empty_allow_list_makes_no_grant() {
        let sites = store("empty");
        sites.migrate(&[]).unwrap();
        assert!(sites.list().unwrap().is_empty());
    }

    #[test]
    fn revoked_denied_blocked_and_unreadable() {
        let sites = store("revoke");
        sites.record("a.test", BrowserSiteDecision::Always).unwrap();
        assert!(sites.revoke("a.test").unwrap());
        assert_eq!(sites.judge("https://a.test/", false, &[]), Verdict::Ask);
        sites.record("a.test", BrowserSiteDecision::Deny).unwrap();
        assert!(matches!(
            sites.judge("https://a.test/", false, &[]),
            Verdict::Refuse(_)
        ));
        let blocked = ["b.test".to_string()];
        assert!(matches!(
            sites.judge("https://b.test/", false, &blocked),
            Verdict::Refuse(_)
        ));
        std::fs::write(&sites.path, b"{").unwrap();
        assert!(matches!(
            sites.judge("https://c.test/", false, &[]),
            Verdict::Refuse(_)
        ));
    }
}
