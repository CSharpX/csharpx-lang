#[path = "../build.rs"]
#[allow(dead_code)]
mod build_script;

use build_script::cache_flags;

#[test]
fn sdk_cache_identity_survives_relocation() {
    fn packaged(home: &str, cargo: &str, root: &str) -> String {
        let flags = [
            format!("--remap-path-prefix={home}=/build"),
            format!("--remap-path-prefix={cargo}=/cargo"),
            format!("--remap-path-prefix={root}=/csharpx"),
            "-C".into(),
            "target-feature=+crt-static".into(),
        ];
        cache_flags(&flags.join("\x1f"), home, cargo, root)
    }
    let first = packaged("/Users/a", "/Users/a/.cargo", "/Users/a/src");
    let second = packaged("/Users/b", "/work/cargo", "/work/with = sign");
    assert_eq!(first, second);
    assert!(first.ends_with("\x1f-C\x1ftarget-feature=+crt-static"));
}

#[test]
fn cache_identity_keeps_custom_flags_and_remap_order() {
    let normalize = |flags: &str| cache_flags(flags, "/h", "/c", "/r");
    let custom = "--remap-path-prefix=/other=/csharpx\x1f--remap-path-prefix=/r=/else";
    assert_eq!(normalize(custom), custom);
    let root = "--remap-path-prefix=/r=/csharpx";
    let home = "--remap-path-prefix=/h=/build";
    assert_ne!(
        normalize(&format!("{root}\x1f{home}")),
        normalize(&format!("{home}\x1f{root}"))
    );
    assert_ne!(
        normalize(&format!("{root}\x1f-Copt-level=1")),
        normalize(&format!("{root}\x1f-Copt-level=2"))
    );
}
