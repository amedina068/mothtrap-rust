//! The in-app rule of the scenario `in_app_rule` excludes this module.

use crate::Failure;

#[inline(never)]
pub fn in_app_helper_fail() {
    mothtrap::capture_error(&Failure::new("contract in_app_rule"));
}
