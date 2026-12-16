//! Emit the same offline description served by the installed Admin API.
fn main() {
    print!("{}", ragon_web_server::admin::openapi::description());
}
