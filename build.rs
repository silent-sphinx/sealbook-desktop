fn main() {
    // The app is dark-only, so std-widgets (scroll bars) must not follow a light system theme.
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into());
    slint_build::compile_with_config("ui/app.slint", config).expect("Slint UI failed to compile");
}
