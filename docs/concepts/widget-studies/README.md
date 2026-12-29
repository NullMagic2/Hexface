# HexTk Classic · Gemini Neon handoff

Implement and review each base widget independently in the HexTk source checkout. Start with [TreeView](TreeView.md), then [SearchEntry](SearchEntry.md). Each brief includes its own visual reference, production entry points and acceptance checks.

## Working with the references

The two screenshots came from native HexTk previews. The included Rust modules show how to reproduce the states. The [preview stylesheet](classic.css) contains demo overrides, including window chrome. Keep the existing window decoration and use the widget references to guide the shared Classic theme.

From this directory, run either preview on a graphical Linux desktop with a compatible Rust compiler and the HexTk 0.8.5 SDK.

```sh
./run.sh tree
./run.sh search
```

The launcher defaults to `/usr/lib/x86_64-linux-gnu/hextk`. Set `HEXTK_SDK` to a compatible directory containing `libhex_toolkit.rlib` and its `deps` directory if needed. The archive includes the shared Hexface window helper and its compile-time SVG assets. Preserve the extracted directory structure. The full toolkit and compiler are separate.

## Review standard

Treat dimensions as logical pixels at the reference scale. Reuse existing APIs, palette roles, rendering and accessibility paths. Keep the example data and window sizes in the examples. Neither component requires the other.

For each widget, capture a stock instance linked to the modified toolkit with the demonstration CSS and local styling removed. Record the build, scale, theme and rendering backend. Compare CPU and accelerated rendering where available. Clearly distinguish checks performed, failures and untested cases. A preview built with the installed SDK only establishes the design reference.
