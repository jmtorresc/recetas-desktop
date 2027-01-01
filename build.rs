//! Compila el GResource y, para ejecutar sin instalar (`cargo run`), el esquema de GSettings.

use std::path::PathBuf;
use std::process::Command;

const SCHEMA: &str = "com.jamonete.Recetas.gschema.xml";

fn main() {
    glib_build_tools::compile_resources(
        &["data/resources"],
        "data/resources/resources.gresource.xml",
        "recetas.gresource",
    );

    let schema_dir = PathBuf::from(std::env::var("OUT_DIR").expect("cargo sets OUT_DIR")).join("schemas");
    std::fs::create_dir_all(&schema_dir).expect("create the schema directory");
    std::fs::copy(format!("data/{SCHEMA}"), schema_dir.join(SCHEMA)).expect("copy the schema");
    let status = Command::new("glib-compile-schemas")
        .arg("--strict")
        .arg(&schema_dir)
        .status()
        .expect("glib-compile-schemas must be installed");
    assert!(status.success(), "glib-compile-schemas failed");
    println!("cargo:rustc-env=RECETAS_SCHEMA_DIR={}", schema_dir.display());
    println!("cargo:rerun-if-changed=data/{SCHEMA}");
    println!("cargo:rerun-if-changed=data/com.jamonete.Recetas.metainfo.xml.in");
    println!("cargo:rerun-if-changed=data/icons");
    println!("cargo:rerun-if-env-changed=RECETAS_LOCALEDIR");
    println!("cargo:rerun-if-env-changed=RECETAS_APP_ID");
}
