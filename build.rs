use std::env;
use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());

    // 1. 指定 C 库的搜索路径 (Clib/)
    let osip_lib_dir = manifest_dir.join("ArmClib/libosip2-5.3.0");
    let exosip_lib_dir = manifest_dir.join("ArmClib/libexosip2-5.3.0");

    println!("cargo:rustc-link-search=native={}", osip_lib_dir.display());
    println!(
        "cargo:rustc-link-search=native={}",
        exosip_lib_dir.display()
    );

    // 2. 指定需要链接的 C 静态库/动态库
    // 注意链接顺序：依赖者在前，被依赖者在后 (eXosip2 -> osipparser2 -> osip2)
    println!("cargo:rustc-link-lib=static=eXosip2");
    println!("cargo:rustc-link-lib=static=osipparser2");
    println!("cargo:rustc-link-lib=static=osip2");

    // 如果 C 库使用了 pthread 或 ssl，按需引入
    println!("cargo:rustc-link-lib=pthread");
    // eXosip2 DNS SRV/NAPTR 查询依赖 libresolv (__res_query, __dn_expand)
    println!("cargo:rustc-link-lib=resolv");

    // 3. 指定头文件包含目录 (Cinc/)
    let osip_inc = manifest_dir.join("Cinc/libosip2-5.3.0");
    let exosip_inc = manifest_dir.join("Cinc/libexosip2-5.3.0");

    // 当头文件改变时重新触发构建
    println!("cargo:rerun-if-changed=Cinc");
    println!("cargo:rerun-if-changed=ArmClib");

    // 4. 使用 bindgen 自动扫描头文件生成 Rust 绑定
    let bindings = bindgen::Builder::default()
        // 告诉 clang 先包含系统时间头文件，解决 struct timeval 不完整类型的报错
        .clang_arg("-include")
        .clang_arg("sys/time.h")
        // 入口头文件，或者直接指定具体头文件
        .header(exosip_inc.join("eXosip2/eXosip.h").to_str().unwrap())
        .header(osip_inc.join("osip2/osip.h").to_str().unwrap())
        .header(osip_inc.join("osipparser2/osip_parser.h").to_str().unwrap())
        // 添加 -I 头文件搜索路径
        .clang_arg(format!("-I{}", osip_inc.display()))
        .clang_arg(format!("-I{}", exosip_inc.display()))
        // 遇到 C 常量定义或结构体时的解析配置
        .parse_callbacks(Box::new(bindgen::CargoCallbacks::new()))
        .generate()
        .expect("无法生成 C 库绑定文件");

    // 将生成的 bindings.rs 写入 Cargo 输出目录 ($OUT_DIR)
    let out_path = PathBuf::from(env::var("OUT_DIR").unwrap());
    bindings
        .write_to_file(out_path.join("bindings.rs"))
        .expect("无法写入 bindings.rs");

    println!("cargo:rerun-if-changed=src/");
    cbindgen::Builder::new()
        .with_crate(manifest_dir)
        .with_language(cbindgen::Language::C)
        .with_include_guard("GB28181_RS_H")
        .with_cpp_compat(true)
        .generate()
        .expect("cbindgen failed")
        .write_to_file("include/gb28181_rs.h");
}
