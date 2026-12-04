use std::{env, ffi::OsString, path::Path};

pub(crate) fn path_with_companion(executable: &str, inherited_path: Option<OsString>) -> OsString {
    let executable = Path::new(executable);
    assert!(
        executable.is_absolute(),
        "Cargo-provided companion CLI path must be absolute: {executable:?}"
    );
    assert!(
        executable.is_file(),
        "Cargo-built companion CLI is not a regular file at {executable:?}; ensure the package's CLI binary target is built for this E2E test"
    );
    let directory = executable
        .parent()
        .filter(|directory| directory.is_dir())
        .unwrap_or_else(|| {
            panic!("Cargo-built companion CLI has no existing parent directory: {executable:?}")
        });

    let mut paths = vec![directory.to_path_buf()];
    if let Some(inherited_path) = inherited_path {
        paths.extend(env::split_paths(&inherited_path));
    }
    env::join_paths(paths).unwrap_or_else(|error| {
        panic!("could not construct PATH with Cargo-built companion CLI at {directory:?}: {error}")
    })
}
