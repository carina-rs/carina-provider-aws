use carina_core::provider::ProviderError;

// This margin is the cross-host clock-skew budget between the process that
// first sends the token and a later process that polls or resumes it.
const TOKEN_CLOCK_SKEW_MARGIN_SECS: u64 = 15 * 60;

/// Proof that a token is inside `WINDOW_SECS` minus the clock-skew margin
/// at the clock reading passed to [`Self::check`].
///
/// ```compile_fail,E0451
/// use carina_aws_types::FreshToken;
///
/// let token = FreshToken::<_, 3600> {
///     token: "token",
///     first_used_at_unix_secs: 1000,
/// };
/// ```
///
/// ```compile_fail,E0308
/// use carina_aws_types::FreshToken;
///
/// fn needs_one_hour(_: FreshToken<&str, 3600>) {}
/// let token = FreshToken::<_, 129600>::check("token", 1000, 1000).unwrap();
/// needs_one_hour(token);
/// ```
pub struct FreshToken<T, const WINDOW_SECS: u64> {
    token: T,
    first_used_at_unix_secs: u64,
}

impl<T, const WINDOW_SECS: u64> FreshToken<T, WINDOW_SECS> {
    pub fn check(token: T, first_used_at_unix_secs: u64, now_unix_secs: u64) -> Option<Self> {
        const { assert!(WINDOW_SECS > TOKEN_CLOCK_SKEW_MARGIN_SECS) };

        let elapsed = now_unix_secs.checked_sub(first_used_at_unix_secs)?;
        (elapsed < WINDOW_SECS - TOKEN_CLOCK_SKEW_MARGIN_SECS).then_some(Self {
            token,
            first_used_at_unix_secs,
        })
    }

    pub fn token(&self) -> &T {
        &self.token
    }

    pub fn first_used_at_unix_secs(&self) -> u64 {
        self.first_used_at_unix_secs
    }
}

/// Return the current Unix timestamp in seconds.
pub fn unix_timestamp_now() -> carina_core::provider::ProviderResult<u64> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .map_err(|error| {
            ProviderError::internal_caused_by("system clock is before Unix epoch", error)
        })
}

#[cfg(test)]
mod tests {
    use super::FreshToken;

    fn check_window<const WINDOW_SECS: u64>(first_rejected_elapsed: u64) {
        let first_used_at_unix_secs = 1_000_000;
        assert!(
            FreshToken::<_, WINDOW_SECS>::check(
                "token",
                first_used_at_unix_secs,
                first_used_at_unix_secs + first_rejected_elapsed - 1,
            )
            .is_some()
        );
        assert!(
            FreshToken::<_, WINDOW_SECS>::check(
                "token",
                first_used_at_unix_secs,
                first_used_at_unix_secs + first_rejected_elapsed,
            )
            .is_none()
        );
        assert!(
            FreshToken::<_, WINDOW_SECS>::check(
                "token",
                first_used_at_unix_secs,
                first_used_at_unix_secs - 1,
            )
            .is_none()
        );

        let token = FreshToken::<_, WINDOW_SECS>::check(
            String::from("original token"),
            first_used_at_unix_secs,
            first_used_at_unix_secs,
        )
        .expect("token is fresh at first use");
        assert_eq!(token.token(), "original token");
        assert_eq!(token.first_used_at_unix_secs(), first_used_at_unix_secs);
    }

    #[test]
    fn one_hour_window() {
        check_window::<3600>(45 * 60);
    }

    #[test]
    fn thirty_six_hour_window() {
        check_window::<129600>(35 * 60 * 60 + 45 * 60);
    }
}
