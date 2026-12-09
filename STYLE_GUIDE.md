<!--
Module: hex_toolkit.documentation.style_guide
Purpose: Define reusable modules, shared contracts, readable code and module comments.
Created: 2026-10-05
Architecture: Adapted from the FreeDOS PC-98 project. ARCHITECTURE.md owns toolkit
boundaries; this guide applies its reusable coding rules to handwritten Rust.
-->

# Hex Toolkit style guide

Do not change this style guide unless the user explicitly requests it.
Use reusable modules, data types and constants that a human can understand.
The borrowed original is preserved in reference/STYLE_GUIDE.md.original.txt;
its SHA256 and source path are recorded in reference/provenance.json.

## Reusable modules and clear boundaries

Give each module one coherent responsibility and a small public interface.
Keep related data types, functions, validation, constants and helpers for the same
concept together in its owning module. Avoid fragmented files that force readers
to follow one concept across multiple small modules. Do not create separate files
just for types, errors, individual functions or a few helpers. File length alone
is not a reason to split a coherent module.

Create a separate module when it owns a distinct concept or responsibility with a
clear interface and independent callers. Keep shared contracts in one owning
module and import them wherever needed; do not duplicate them to accommodate a
file split. When extending existing code, prefer the concept's existing module
over another fragment. Consolidate related fragments when working on that area
and doing so preserves its public contracts.

Implementation modules must not contain tests. Keep all tests in separate test
folders, such as the top-level tests/ directory, outside implementation folders.
Do not embed unit tests, #[cfg(test)] modules, test-only helpers, fixtures or
executable documentation tests in implementation files. Keep test helpers and
fixtures with the separate tests.

Separate widget state, layout, rendering, platform integration, callback dispatch,
future scheduling and reporting. Reuse shared behavior instead of duplicating
helpers. Avoid generic frameworks that obscure simple contracts. Pass required
services explicitly and keep global mutable state out of implementation modules.
Keep public entry points thin and free of import-time side effects.

Use Rust 2024 for toolkit crates. Keep edition = "2024" in their manifests;
the main package currently declares Rust 1.85 as its minimum toolchain.

The deliverable toolkit must be implemented in Rust. Do not add C/C++/assembly
implementation, GTK/GLib/GObject bindings, C renderers, legacy fallbacks or build
scripts that compile legacy code. Reference metadata and license text are data.
Rust std may call host operating-system services; external operating systems and
compiler runtimes are not toolkit code. Any future dependency requires an audit
for native implementation or indirect legacy bindings before being introduced.

Remove unused code instead of adding allow(dead_code), widening visibility or
suppressing warnings. Keep reusable APIs in their owning library.

## Reusable data types and constants

Define each shared contract once. Use descriptive structs and enums instead of
ambiguous tuples or interchangeable integers. Validate external representations
at boundaries. Document ownership, lifetimes, units, valid ranges and errors.
Represent unavailable or unsupported functionality explicitly.

Magic numbers are prohibited. Protocol fields, response IDs, pixel limits,
capacities, alignment, timeouts and policy values require descriptive constants
in their owning module. Derive related values from a shared definition. Zero/one
identities and ordinary loop initialization do not require artificial constants.
Deliberate test data belongs in named fixtures or described scenarios. Preserve
upstream attribution when translating algorithms; never include legacy source.

## Formatting and module comments

Use four-space Rust indentation, spaces around operators, and blank lines between
functions and logical steps. Prefer small readable functions, explicit failure
paths and comments explaining invariants. Use rustfmt when it is available.

Every handwritten file begins with a module comment containing Module, Purpose,
Created (YYYY-MM-DD), and Architecture. Explain which callers and lower-level
services it connects and which responsibility it owns. Preserve creation dates.
Generated data must remain valid; describe strict JSON schemas in architecture
rather than inserting comments. Generated reports name their generator and sources.

Document non-obvious API contracts: inputs, outputs, failure behavior, ownership,
units and invariants when they cannot be understood from names and types. Simple
getters, setters, fields and enum variants do not need individual documentation
that merely repeats their names. Do not enforce blanket missing-docs linting that
forces such comments. Comments must describe implemented behavior, not planned
safeguards. Do not use backticks in code comments or docstrings. Markdown prose
may use normal formatting.

Avoid excessive or fragmented comments. Do not annotate every field or statement
with a paraphrase of its name, type or obvious operation. Group related explanations
into one coherent comment on the owning type, function or logical block. For
example, explain ScrollbarGeometry's snapshot, coordinate space and clipping
contract together above the struct instead of repeating that explanation above
each field. Use enough detail to explain the contract, without making the comment
longer merely to combine it. Keep separate comments only for distinct non-obvious
constraints, safety invariants or required API documentation; required field docs
should be concise and should not duplicate the grouped explanation.
Keep one grouped explanation on the owning type or operation when several nearby
members share a contract. Merge overlapping long comments into that explanation;
do not attach a comment to every function or line. Retain a separate comment only
where it explains a distinct essential constraint or safety invariant.
Essential comments and the required module headers must stay during comment cleanup.
Keep each comment block, including module headers and API documentation, at no
more than 10 source lines. Condense the explanation without losing essential
ownership, safety, failure or attribution details; do not split it merely to fit.

Separate function definitions and data type declarations with a blank line,
including adjacent short one-line functions and private helper types. Place a
declaration's attributes and essential documentation directly above it, with the
blank line before that block. Do not compress multiple function or type definitions
onto one line.
