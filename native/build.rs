// 将 Windows 图标与版本信息嵌入可执行文件（资源管理器 / 任务栏显示 exe 图标）
fn main() {
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    embed_resource::compile("assets/app.rc", embed_resource::NONE)
        .manifest_optional()
        .unwrap();
}
