use super::*;

pub fn command(args: &[String], stop: impl Fn() -> bool) -> io::Result<()> {
    let mut app = "Unknown";
    let mut reason = "Unknown";
    let mut commands = vec![];
    let mut options = args.iter();
    while let Some(arg) = options.next() {
        match arg.as_str() {
            "-n" | "--application-name" => {
                app = options
                    .next()
                    .ok_or_else(|| invalid("missing application"))?
            }
            "-r" | "--reason" => {
                reason = options.next().ok_or_else(|| invalid("missing reason"))?
            }
            s if s.starts_with("--application-name=") => app = &s[19..],
            s if s.starts_with("--reason=") => reason = &s[9..],
            "-q" | "--query" => commands.extend(["GetActive", "GetInhibitors"]),
            "-t" | "--time" => commands.push("GetActiveTime"),
            "-l" | "--lock" => commands.push("Lock"),
            "-c" | "--cycle" => commands.push("Cycle"),
            "-a" | "--activate" => commands.push("activate"),
            "-d" | "--deactivate" => commands.push("deactivate"),
            "-p" | "--poke" => commands.push("SimulateUserActivity"),
            "-i" | "--inhibit" => commands.push("Inhibit"),
            "--exit" => commands.push("Quit"),
            _ => return Err(invalid("unknown screensaver option")),
        }
    }
    if commands.is_empty() {
        commands.push("GetActive")
    }
    let mut bus = Bus::connect_address(&std::env::var("DBUS_SESSION_BUS_ADDRESS").map_err(other)?)
        .map_err(other)?;
    let id = require(&mut bus, EP.service)?;
    if commands.contains(&"Quit") {
        commands = vec!["Quit"]
    }
    let mut hold = None;
    for command in commands {
        if command == "Inhibit" && hold.is_some() {
            continue;
        }
        let (method, body) = match command {
            "activate" | "deactivate" => ("SetActive", vec![B::Bool(command == "activate")]),
            "Inhibit" => ("Inhibit", vec![text(app), text(reason)]),
            _ => (command, vec![]),
        };
        let result = call(&mut bus, &id, EP.path, EP.interface, method, body)?;
        match (method, result.as_slice()) {
            ("GetActive", [B::Bool(active)]) => println!(
                "The screensaver is {}",
                if *active { "active" } else { "inactive" }
            ),
            ("GetActiveTime", [B::U32(n)]) => {
                println!("The screensaver has been active for {n} seconds.")
            }
            ("GetInhibitors", [B::Array { values, .. }]) => {
                if values.is_empty() {
                    println!("The screensaver is not inhibited")
                }
                for item in values {
                    if let B::String(s) = item {
                        println!("\t{s}")
                    }
                }
            }
            ("Inhibit", [B::U32(n)]) => hold = Some(*n),
            (_, []) => (),
            _ => return Err(invalid("unexpected saver response")),
        }
    }
    if let Some(cookie) = hold {
        while !stop() {
            check(&mut bus, EP.service, &id)?;
            std::thread::sleep(Duration::from_millis(250))
        }
        call(
            &mut bus,
            &id,
            EP.path,
            EP.interface,
            "UnInhibit",
            vec![B::U32(cookie)],
        )?;
    }
    Ok(())
}
