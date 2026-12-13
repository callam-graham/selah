//! Print what selah reads from media files: `cargo run -p selah-media --example probe FILE...`

fn main() {
    for path in std::env::args_os().skip(1) {
        match selah_media::probe::probe(path.as_ref()) {
            Ok((info, tags)) => println!("{}\n{info:#?}\n{tags:#?}", path.display()),
            Err(error) => eprintln!("{}: {error}", path.display()),
        }
    }
}
