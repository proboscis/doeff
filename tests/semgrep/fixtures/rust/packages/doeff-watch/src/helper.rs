// Fixture for doeff-watch-threads-and-poll-have-one-entry: the one file that may start a thread.
// Not compiled -- no crate references this file.

fn helper_thread() {
    let _ = std::thread::Builder::new().spawn(|| ());
}
