#[cfg(windows)]
fn main() {
    // Explorer reads the ICO from the EXE before the Slint window starts.
    println!("cargo:rerun-if-changed=ui/app-icon.rc");
    println!("cargo:rerun-if-changed=ui/app-icon.ico");
    embed_resource::compile("ui/app-icon.rc", embed_resource::NONE)
        .manifest_required()
        .expect("embed Windows application icon");

    slint_build::compile_with_config(
        "ui/app.slint",
        // The custom panels use light surfaces, so their controls need a matching palette.
        slint_build::CompilerConfiguration::new().with_style("fluent-light".into()),
    )
    .expect("compile Slint UI");
}

#[cfg(not(windows))]
fn main() {}
