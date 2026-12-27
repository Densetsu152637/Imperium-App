//! Whether a session is given the maths tool.

use imperium_local::cas_env::{self, Pins, Status};
use imperium_tools::CasTool;
use std::path::Path;

/// The tool of session `id`, when the calculator's environment under `data_dir` is set up. It
/// is offered only once its own check inside the confinement passes.
pub(crate) fn for_session(data_dir: &Path, id: &str) -> Option<CasTool> {
    let Status::Ready(ready) = cas_env::status(data_dir, &Pins::current()?) else {
        return None;
    };
    Some(CasTool::new(
        ready.dir,
        ready.python,
        data_dir.join("runtimes").join("cas-tmp"),
        Some(id.to_owned()),
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_environment_that_is_not_set_up_offers_no_tool() {
        let data = tempfile::tempdir().unwrap();
        assert!(super::for_session(data.path(), "s").is_none());
    }
}
