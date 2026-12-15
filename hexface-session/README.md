# Hexface Session

Hexface Session gives the desktop a native Rust session manager with predictable application startup, session saving and recovery, and explicit control over logout and system actions.

It implements the recorded Linux/X11 session behavior through HexTk's installed Rust APIs: D-Bus client coordination, authenticated local ICE/XSMP, legacy X11 saving, owned startup processes, durable saved sessions, and native session preferences. Optional agents, power, locking, display-manager, and update services retain their own authorities and are described by a typed capability manifest.

The code in this folder is the `session_manager` module of the Hexface application package. It is compiled by the root workspace, keeping the session component together without duplicating the shared desktop services.

Use `hextk-desktop-session --session-capabilities` for build/configuration support, or `--session-manager-capabilities` for a running manager's observations. Session settings are available through `hexface-session-settings` and the desktop settings dashboard.

The [milestone report](../milestones/hexface-session-milestones.html) records the implementation scope, source provenance, and separate acceptance gates. The [project introduction](../README.md) covers the SDK, building, and managed session selection.
