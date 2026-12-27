//! The Android background check: the JNI function `ApprovalCheck.run` calls from the periodic job,
//! with no window, activity or Tauri runtime. It reads the paired computers, connects to each
//! through the same transport as the app, lists the waiting approvals and returns the
//! notifications the job should post, as JSON. It answers nothing and runs nothing.
//!
//! Only pinned computers can be paired (`pairing`), so the platform verifier is not initialised.

use jni::JNIEnv;
use jni::objects::{JClass, JString};
use jni::sys::jstring;

use crate::check;
use crate::pairing::PinnedDialer;

// Java finds the function by this exact symbol name; no other unsafe code is here.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_densetsu152637_imperium_phone_ApprovalCheck_run<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    dir: JString<'local>,
    tokens: JString<'local>,
) -> jstring {
    let dir: Option<String> = env.get_string(&dir).ok().map(Into::into);
    let tokens: Option<String> = env.get_string(&tokens).ok().map(Into::into);
    // A panic must not cross into Java.
    let notes = std::panic::catch_unwind(|| {
        let (Some(dir), Some(tokens)) = (dir, tokens) else {
            return "[]".to_string();
        };
        check::run_blocking(&PinnedDialer, std::path::Path::new(&dir), &tokens)
    })
    .unwrap_or_else(|_| "[]".to_string());
    env.new_string(notes)
        .map_or(std::ptr::null_mut(), JString::into_raw)
}
