mod shared;
fn main() {
    shared::run(
        &hyper_lsp_core::Handle {
            workspace: "sample".into(),
            host: shared::host(),
        },
        None,
    );
}
