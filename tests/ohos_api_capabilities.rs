//! Tests for OpenHarmony API 20 / 23 / 26 feature-tier capability resolution.

#[cfg(not(target_env = "ohos"))]
#[path = "../src/platform_impl/ohos/features.rs"]
mod features;

#[cfg(target_env = "ohos")]
use winit::platform::ohos as features;

#[test]
fn api_capabilities_match_compiled_feature_tier() {
    let expected_min_api = if cfg!(feature = "api-26") {
        26
    } else if cfg!(feature = "api-23") {
        23
    } else {
        20
    };
    assert_eq!(features::MIN_API, expected_min_api);

    for api in [20, 22, 23, 25, 26, 27] {
        let caps = features::ApiCapabilities::for_api(api);
        assert_eq!(caps.api_level, api);
        assert_eq!(caps.minimum_api_level, features::MIN_API);
        assert_eq!(caps.compiled_api23, cfg!(feature = "api-23"));
        assert_eq!(caps.compiled_api26, cfg!(feature = "api-26"));
        assert_eq!(caps.api23, cfg!(feature = "api-23") && api >= 23);
        assert_eq!(caps.api26, cfg!(feature = "api-26") && api >= 26);
    }

    #[cfg(target_env = "ohos")]
    {
        let _: fn() -> features::ApiCapabilities = features::api_capabilities;
    }
}
