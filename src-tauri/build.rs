fn main() {
    // 缺少交叉编译产物时仍允许 cargo test / tauri dev 通过资源目录检查。
    let _ = std::fs::create_dir_all("resources/remote");
    tauri_build::build()
}
