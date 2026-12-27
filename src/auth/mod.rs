//! Signing in and creating an account: the form rules, the network flows and the
//! screen that drives them.

pub mod camera;
pub mod enclave;
pub mod flows;
pub mod lock_name;
pub mod qr;
pub mod screen;
pub mod touch_id;

use zeroize::Zeroizing;

/// A copy of a password that is wiped when dropped. It is allocated at its full
/// length, so no shorter buffer is left behind as it fills.
pub fn secret(text: &str) -> Zeroizing<String> {
    Zeroizing::new(text.to_owned())
}

/// For the vault, which takes a `String` and wipes it itself. The buffer is
/// moved, so no other copy is made.
pub fn hand_over(mut password: Zeroizing<String>) -> String {
    std::mem::take(&mut *password)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handing_over_a_password_leaves_no_copy_behind() {
        let password = secret("correct horse battery");
        let buffer = password.as_ptr();

        let handed = hand_over(password);

        assert_eq!(handed.as_ptr(), buffer);
    }
}
