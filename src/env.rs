//! The process environment as a parameter, so nothing reads global state and tests never
//! touch the real environment.

/// Reads one environment variable.
pub type Env<'a> = &'a dyn Fn(&str) -> Option<String>;

/// `$HOME` (`%USERPROFILE%` on Windows); `None` when unset or empty.
pub fn user_home(env: Env) -> Option<std::path::PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    env(var).filter(|v| !v.is_empty()).map(Into::into)
}

/// The variable that moves an agent's folder, and the folder it has in the home without it.
fn agent_var(source: crate::contract::Source) -> (&'static str, &'static str) {
    use crate::contract::Source;
    match source {
        Source::ClaudeCode => ("CLAUDE_CONFIG_DIR", ".claude"),
        Source::Codex => ("CODEX_HOME", ".codex"),
        Source::Cursor => ("CURSOR_CONFIG_DIR", ".cursor"),
        Source::Copilot => ("COPILOT_CONFIG_DIR", ".copilot"),
    }
}

/// Whether the variable is one that moves an agent's folder.
pub fn moves_an_agent(var: &str) -> bool {
    crate::contract::Source::ALL
        .into_iter()
        .any(|source| agent_var(source).0 == var)
}

/// The agents' folders that are not the usual ones, as the variables that say so. Only full
/// paths: a relative one means another folder to whoever starts somewhere else.
pub fn moved_agents(env: Env) -> Vec<(&'static str, String)> {
    let moved = |source| {
        let (var, dot) = agent_var(source);
        let dir = env(var).filter(|d| std::path::Path::new(d).is_absolute())?;
        let usual = user_home(env).map(|h| h.join(dot));
        (usual.as_deref() != Some(std::path::Path::new(&dir))).then_some((var, dir))
    };
    crate::contract::Source::ALL
        .into_iter()
        .filter_map(moved)
        .collect()
}

/// An agent's own configuration folder: its variable (`$CLAUDE_CONFIG_DIR`), or its folder in the
/// home (`~/.claude`). The one place that decides it, for the readers and for the hook files alike.
pub fn agent_dir(env: Env, source: crate::contract::Source) -> Option<std::path::PathBuf> {
    let (var, dot) = agent_var(source);
    match env(var).filter(|d| !d.is_empty()) {
        Some(dir) => Some(dir.into()),
        None => user_home(env).map(|h| h.join(dot)),
    }
}
