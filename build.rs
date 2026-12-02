fn main() -> Result<(), embed_resource::CompilationResult> {
    println!("cargo:rerun-if-changed=assets/worklog.rc");
    println!("cargo:rerun-if-changed=assets/worklog.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile_for("assets/worklog.rc", &["Worklog"], embed_resource::NONE)
            .manifest_optional()?;
    }
    Ok(())
}
