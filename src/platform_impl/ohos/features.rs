//! Compiled OpenHarmony API tier capabilities intersected with a runtime SDK API level.

/// Minimum OpenHarmony SDK API level required by the features compiled into this crate.
pub const MIN_API: u32 = if cfg!(feature = "api-26") {
    26
} else if cfg!(feature = "api-23") {
    23
} else {
    20
};

/// Effective OpenHarmony API capabilities compiled into this crate intersected with a runtime SDK
/// API level.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ApiCapabilities {
    /// Runtime OpenHarmony SDK API level reported by `OH_GetSdkApiVersion`.
    pub api_level: u32,
    /// Minimum OpenHarmony SDK API level required by the compiled Cargo feature tier.
    pub minimum_api_level: u32,
    /// Whether API 23 enhancements (`api-23`) were compiled into this crate.
    pub compiled_api23: bool,
    /// Whether API 26 enhancements (`api-26`) were compiled into this crate.
    pub compiled_api26: bool,
    /// Whether API 23 enhancements are both compiled in and supported on this runtime.
    pub api23: bool,
    /// Whether API 26 enhancements are both compiled in and supported on this runtime.
    pub api26: bool,
}

impl ApiCapabilities {
    /// Computes effective API capabilities for a supplied OpenHarmony SDK API level.
    pub const fn for_api(api_level: u32) -> Self {
        Self::with_compiled(api_level, cfg!(feature = "api-23"), cfg!(feature = "api-26"))
    }

    const fn with_compiled(api_level: u32, api23: bool, api26: bool) -> Self {
        let api23 = api23 || api26;
        Self {
            api_level,
            minimum_api_level: MIN_API,
            compiled_api23: api23,
            compiled_api26: api26,
            api23: api23 && api_level >= 23,
            api26: api26 && api_level >= 26,
        }
    }

    /// Queries the current device's OpenHarmony SDK API level and computes effective capabilities.
    #[cfg(target_env = "ohos")]
    pub fn current() -> Self {
        let api_level = u32::try_from(openharmony_ability::sdk_api_version()).unwrap_or(0);
        Self::for_api(api_level)
    }
}

/// Returns the effective OpenHarmony API capabilities for the running device.
#[cfg(target_env = "ohos")]
pub fn api_capabilities() -> ApiCapabilities {
    ApiCapabilities::current()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enhancements_require_both_build_and_runtime_support() {
        assert_eq!(ApiCapabilities::for_api(20).minimum_api_level, MIN_API);
        for api in [20, 22, 23, 25, 26, 27] {
            for (compiled23, compiled26) in [(false, false), (true, false), (true, true)] {
                let c = ApiCapabilities::with_compiled(api, compiled23, compiled26);
                assert_eq!(c.api_level, api);
                assert_eq!(c.compiled_api23, compiled23);
                assert_eq!(c.compiled_api26, compiled26);
                assert_eq!(c.api23, compiled23 && api >= 23);
                assert_eq!(c.api26, compiled26 && api >= 26);
                assert_eq!(c.minimum_api_level, MIN_API);
            }
        }
    }
}
