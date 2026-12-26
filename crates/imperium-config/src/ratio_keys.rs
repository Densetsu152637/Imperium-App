//! The names a user's Ratio keys have in a secret store. Files in data folders are sealed under
//! them, so a key that is replaced takes every one of those files with it: when two stores with
//! different keys are merged, both keys stay.

use crate::secrets::{SecretError, SecretName, SecretStore, Unguarded};

const FIRST: &str = "imperium.ratio.tape-key";
/// The most keys kept: the one in use, and those that only open what they sealed.
const MOST: usize = 9;

/// The name of the key in use, then those of the further ones.
pub fn ratio_key_names() -> impl Iterator<Item = SecretName> {
    std::iter::once(FIRST.to_owned())
        .chain((2..=MOST).map(|n| format!("{FIRST}-{n}")))
        .filter_map(SecretName::internal_owned)
}

pub(crate) fn is_ratio_key(name: &SecretName) -> bool {
    name.as_str() == FIRST
}

/// Adds the key `value` to `target` under the first name that is free or holds it already, so no
/// other key is replaced.
pub(crate) fn add_ratio_key(
    target: &dyn SecretStore,
    value: &str,
    guard: &Unguarded,
) -> Result<(), SecretError> {
    for name in ratio_key_names() {
        match target.load_raw(&name, guard)? {
            Some(held) if held == value => return Ok(()),
            Some(_) => {}
            None => return target.store_raw(&name, value, guard),
        }
    }
    Err(SecretError::File(format!(
        "the target already holds {MOST} other Ratio keys"
    )))
}
