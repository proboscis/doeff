// Fixture for doeff-watch-threads-and-poll-have-one-entry.
// Not compiled -- no crate references this file.

fn started_without_the_mask() {
    let _ = std::thread::Builder::new().name("reader".into()).spawn(|| ());
}

fn waited_without_the_outcome(entry: &mut libc::pollfd) -> bool {
    unsafe { libc::poll(entry, 1, -1) <= 0 }
}

fn spawned_without_the_mask() {
    let _ = std::thread::spawn(|| ());
}

fn allowed() {
    let _ = helper_thread("reader", 64 << 10, || ());
    let _ = sys::poll_readable(&[0], None);
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_test_may_spawn_directly() {
        std::thread::spawn(|| ()).join().unwrap();
    }
}
