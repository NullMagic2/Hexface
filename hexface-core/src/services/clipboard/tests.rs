use super::*;
use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
};
struct Display(Child);
impl Drop for Display {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn store(
    client: &Worker,
    targets: X11SelectionStoreTargets,
) -> io::Result<X11SelectionStoreOutcome> {
    match client.run(Op::Store {
        time_ms: client.time()?,
        timeout: BUDGET,
        targets,
    })? {
        Reply::Stored(report) => Ok(report.outcome),
        _ => Err(invalid("store response")),
    }
}
fn offer(client: &Worker, bytes: &[u8]) -> io::Result<X11SelectionOffer> {
    let text = client.intern(b"UTF8_STRING")?;
    let binary = client.intern(b"application/octet-stream")?;
    X11SelectionOffer::new_large(vec![
        X11SelectionLargeTarget {
            target: text,
            property_type: text,
            data: X11SelectionPayload::new(SelectionFormat::Bits8, b"saved").map_err(error)?,
        },
        X11SelectionLargeTarget {
            target: binary,
            property_type: binary,
            data: X11SelectionPayload::new(SelectionFormat::Bits8, bytes).map_err(error)?,
        },
    ])
    .map_err(error)?
    .with_store_targets(X11SelectionStoreTargets::All)
    .map_err(error)
}
#[test]
fn private_x11_persists_incremental_formats_and_abandons_failed_handoffs() -> io::Result<()> {
    use X11SelectionStoreOutcome::*;
    let mut server = Display(
        Command::new("Xvfb")
            .args([
                "-displayfd",
                "1",
                "-screen",
                "0",
                "800x600x24",
                "-nolisten",
                "tcp",
                "-ac",
                "-noreset",
            ])
            .stdout(Stdio::piped())
            .spawn()?,
    );
    let mut number = String::new();
    BufReader::new(server.0.stdout.take().unwrap()).read_line(&mut number)?;
    let display = format!(":{}", number.trim().parse::<u16>().map_err(error)?);
    let (tx, rx) = mpsc::channel();
    let (stop, done) = mpsc::channel();
    let name = display.clone();
    let handle = thread::spawn(move || -> io::Result<()> {
        let mut manager = Manager::start_x11(&name)?;
        tx.send(()).unwrap();
        while done.try_recv() == Err(mpsc::TryRecvError::Empty)
            && manager.poll(Duration::from_millis(10))?
        {}
        Ok(())
    });
    rx.recv().map_err(error)?;
    assert!(
        matches!(Manager::start_x11(&display),Err(e) if e.kind()==io::ErrorKind::AlreadyExists)
    );
    let client = Worker::new(&display)?;
    let bytes = (0..700_000).map(|i| i as u8).collect::<Vec<_>>();
    client.claim(offer(&client, &bytes)?, client.time()?)?;
    assert_eq!(store(&client, X11SelectionStoreTargets::All)?, Acknowledged);
    drop(client);
    let reader = Worker::new(&display)?;
    let text = reader.intern(b"UTF8_STRING")?;
    let binary = reader.intern(b"application/octet-stream")?;
    let read = |target| reader.read(target, reader.time()?, Instant::now() + BUDGET);
    assert_eq!(read(text)?.bytes, b"saved");
    assert_eq!(read(binary)?.bytes, bytes);
    let second = Worker::new(&display)?;
    second.claim(
        offer(&second, &vec![0; MAX_X11_SELECTION_BYTES + 1])?,
        second.time()?,
    )?;
    assert_eq!(store(&second, X11SelectionStoreTargets::All)?, Refused);
    assert!(matches!(
        second.run(Op::Owns(second.intern(b"CLIPBOARD")?))?,
        Reply::Owns(true)
    ));
    assert_eq!(
        store(
            &second,
            X11SelectionStoreTargets::Selected(vec![second.intern(b"UTF8_STRING")?])
        )?,
        Acknowledged
    );
    drop(second);
    assert_eq!(read(text)?.bytes, b"saved");
    assert!(read(binary).is_err());
    interrupt(&display)?;
    let replacement = Worker::new(&display)?;
    replacement.claim(offer(&replacement, b"next")?, replacement.time()?)?;
    thread::sleep(BUDGET + Duration::from_millis(200));
    assert_eq!(read(binary)?.bytes, b"next");
    assert_eq!(
        store(&replacement, X11SelectionStoreTargets::All)?,
        Acknowledged
    );
    assert_eq!(capability(true), Persistence::WaylandRequiresCompositor);
    stop.send(()).unwrap();
    handle.join().unwrap()
}

// Advertise INCR, then disappear before sending the first chunk. The owner
// of the next selection must survive even if the old transfer times out.
fn interrupt(display: &str) -> io::Result<()> {
    let (mut x, w) = connection(display).map_err(error)?;
    let clip = atom(&mut x, "CLIPBOARD")?;
    let manager = atom(&mut x, "CLIPBOARD_MANAGER")?;
    let save = atom(&mut x, "SAVE_TARGETS")?;
    let target = atom(&mut x, "UTF8_STRING")?;
    let property = atom(&mut x, "TEST_LIST")?;
    let atoms = atom(&mut x, "ATOM")?;
    let incr = atom(&mut x, "INCR")?;
    x.set_selection_owner(clip, Some(w), 0).map_err(error)?;
    let peer = x.peer_window(w.id()).map_err(error)?;
    x.change_peer_property(
        peer,
        property,
        atoms,
        &X11PropertyData::from_words(vec![target.id()]).map_err(error)?,
    )
    .map_err(error)?;
    x.convert_selection(w, manager, save, Some(property), 0)
        .map_err(error)?;
    let deadline = Instant::now() + BUDGET;
    while Instant::now() < deadline {
        if let Some(X11ServerMessage::Event(X11Event {
            kind: X11EventKind::SelectionRequested(request),
            ..
        })) = x.poll_message(Duration::from_millis(100)).map_err(error)?
        {
            assert_eq!(request.target, target.id());
            let reader = x.peer_window(request.requestor_window).map_err(error)?;
            let prop = x.observed_atom(request.property.unwrap()).map_err(error)?;
            x.change_peer_property(
                reader,
                prop,
                incr,
                &X11PropertyData::from_words(vec![700000]).map_err(error)?,
            )
            .map_err(error)?;
            x.send_selection_notify(
                reader,
                X11SelectionNotifyEvent {
                    time_ms: request.time_ms,
                    requestor_window: reader.id(),
                    selection: clip.id(),
                    target: target.id(),
                    property: request.property,
                },
            )
            .map_err(error)?;
            x.get_selection_owner(clip).map_err(error)?;
            return Ok(());
        }
    }
    Err(io::ErrorKind::TimedOut.into())
}
