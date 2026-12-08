// Render the embedded login template for the browser template checks.
//
// Usage: cargo run --quiet --example render_login [-- "error message"]
//
// The Playwright login specs read this output, so they exercise the same
// minijinja template and escaping the server uses instead of a second renderer.

fn main() {
    let error = std::env::args().nth(1);
    let environment = xwing::templates::environment();
    let html = xwing::templates::render_login(
        &environment,
        "X-wing",
        "/_auth/login",
        "/",
        error.as_deref(),
        "csrf-token",
        "nonce",
    )
    .expect("render the embedded login template");
    print!("{html}");
}
