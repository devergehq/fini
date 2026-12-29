//! Tests only: mail that holds `fini-test-fault:<step>` stops the step it
//! names, so that a test sees what Fini does when one message can't be read.
//! In the app nothing is looked for.

#[cfg(feature = "test-support")]
pub fn at(step: &str, mail: &[u8]) {
    let mark = format!("fini-test-fault:{step};");
    if mail.windows(mark.len()).any(|w| w == mark.as_bytes()) {
        panic!("{}", String::from_utf8_lossy(mail));
    }
}

#[cfg(not(feature = "test-support"))]
#[inline(always)]
pub fn at(_step: &str, _mail: &[u8]) {}
