//! The program the tests start to draw PDF pages, in place of the `imperium` binary.

fn main() {
    let mut arguments = std::env::args_os().skip(1);
    // Linux: the cap unit starts the drawing through this launcher.
    if arguments.next().is_some_and(|first| first == "limit") {
        std::process::exit(imperium_limits::cli::run(
            arguments.collect(),
            &["limit".into()],
        ));
    }
    if let Some(code) = imperium_media::pdf_draw::serve_page_drawing() {
        std::process::exit(code);
    }
}
