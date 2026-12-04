fn main() {
    #[cfg(windows)]
    slint_build::compile_with_config(
        "ui/app.slint",
        // The custom panels use light surfaces, so their controls need a matching palette.
        slint_build::CompilerConfiguration::new().with_style("fluent-light".into()),
    )
    .expect("compile Slint UI");
}
