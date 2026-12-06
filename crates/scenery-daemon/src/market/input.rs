//! Parse what a user pastes to link a repository.

/// A GitHub repository as typed (`.git` stripped).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoRef {
    pub owner: String,
    pub repo: String,
}

impl RepoRef {
    /// Lowercase `owner/repo`.
    pub fn id(&self) -> String {
        format!("{}/{}", self.owner, self.repo).to_lowercase()
    }

    pub fn url(&self) -> String {
        format!("https://github.com/{}", self.id())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum InputError {
    Empty,
    NotGithub,
    NotARepo,
}

/// `^[A-Za-z0-9](?:[A-Za-z0-9-]{0,38})$`
fn valid_owner(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && s.len() <= 39
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// `^[A-Za-z0-9._-]{1,100}$`
fn valid_repo(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 100
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Accepts `owner/repo`, github.com links (https, http or scheme-less, with
/// a trailing slash, `.git` or a `/tree/...` tail), `git@github.com:o/r.git`
/// and a pasted `/plugin marketplace add <repo>` line.
pub fn parse_repo_input(raw: &str) -> Result<RepoRef, InputError> {
    let mut s = raw.trim();
    if s.is_empty() {
        return Err(InputError::Empty);
    }
    if let Some(rest) = s.strip_prefix("/plugin marketplace add") {
        s = rest.trim();
        if s.is_empty() {
            return Err(InputError::Empty);
        }
    }
    if s.contains(char::is_whitespace) {
        return Err(InputError::NotARepo);
    }
    let path = if let Some(rest) = s.strip_prefix("git@") {
        let (host, path) = rest.split_once(':').ok_or(InputError::NotARepo)?;
        if !host.eq_ignore_ascii_case("github.com") {
            return Err(InputError::NotGithub);
        }
        path
    } else if let Some((_, after)) = s.split_once("://") {
        github_path(after)?
    } else if s
        .get(..10)
        .is_some_and(|p| p.eq_ignore_ascii_case("github.com"))
        && s[10..].starts_with('/')
    {
        &s[11..]
    } else if s.split('/').next().is_some_and(|h| h.contains('.'))
        && s.split('/').count() > 2
        && !s.starts_with("github.com")
    {
        // host-looking first segment that is not github.com, e.g. gitlab.com/o/r
        return Err(InputError::NotGithub);
    } else {
        s
    };
    let from_link = s.contains("://") || s.to_lowercase().starts_with("github.com/");
    let path = if from_link {
        path.split(['?', '#']).next().unwrap_or("")
    } else {
        path
    };
    let mut parts = path.split('/');
    let owner = parts.next().unwrap_or("");
    let repo = parts.next().unwrap_or("");
    if owner.is_empty() || repo.is_empty() {
        return Err(InputError::NotARepo);
    }
    let rest: Vec<&str> = parts.collect();
    // Anything past owner/repo is only allowed for a pasted link, and only
    // as a `/tree/...`, `/blob/...` style tail or one trailing slash.
    if !rest.is_empty() && !(rest == [""] || (from_link && matches!(rest[0], "tree" | "blob"))) {
        return Err(InputError::NotARepo);
    }
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    if repo == "." || repo == ".." || !valid_owner(owner) || !valid_repo(repo) {
        return Err(InputError::NotARepo);
    }
    Ok(RepoRef {
        owner: owner.to_string(),
        repo: repo.to_string(),
    })
}

/// `host/path` (after the scheme) to `path`, only for github.com.
fn github_path(after_scheme: &str) -> Result<&str, InputError> {
    let (host, path) = after_scheme.split_once('/').unwrap_or((after_scheme, ""));
    if host.eq_ignore_ascii_case("github.com") || host.eq_ignore_ascii_case("www.github.com") {
        Ok(path)
    } else {
        Err(InputError::NotGithub)
    }
}

#[cfg(test)]
#[path = "input_tests.rs"]
mod tests;
