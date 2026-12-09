use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    let source = "src/platform/theme_transition.metal";
    println!("cargo:rerun-if-changed={source}");
    println!("cargo:rerun-if-env-changed=DEVELOPER_DIR");
    println!("cargo:rerun-if-env-changed=SDKROOT");

    // Metal records source and working-directory paths. Keep them in OUT_DIR
    // so the shader library can be reused by the build cache.
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    fs::copy(source, out_dir.join("theme_transition.metal"))
        .expect("stage theme transition shaders");
    let sdk = env::var_os("SDKROOT").unwrap_or_else(|| "macosx".into());
    let compile = Command::new("xcrun")
        .current_dir(&out_dir)
        .arg("-sdk")
        .arg(&sdk)
        .args([
            "metal",
            "-gline-tables-only",
            "-mmacosx-version-min=26.0",
            "-MO",
            "-c",
            "theme_transition.metal",
            "-o",
            "theme_transition.air",
        ])
        .status()
        .expect("run metal compiler");
    assert!(
        compile.success(),
        "compile theme transition shaders: {compile}"
    );

    let link = Command::new("xcrun")
        .current_dir(&out_dir)
        .arg("-sdk")
        .arg(&sdk)
        .args([
            "metallib",
            "theme_transition.air",
            "-o",
            "theme_transition.metallib",
        ])
        .status()
        .expect("run metallib");
    assert!(link.success(), "link theme transition shaders: {link}");
    fs::remove_file(out_dir.join("theme_transition.air")).expect("remove shader intermediate");
}
