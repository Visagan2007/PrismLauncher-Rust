# AccessKit consumer library

This library is used by code that consumes AccessKit accessibility trees, such as platform adapters. It does not need to be used directly by applications integrating AccessKit.
 
## Prism Launcher (Rust) maintenance patch

This source is AccessKit consumer 0.26.0 from crates.io (upstream revision
405d578cdfd8496ee79020d24cfaac8c29a8a48f). The original MIT, Apache-2.0
and Chromium licenses are included.

The tree-update patch determines orphaned nodes using their final parent links,
independent of update order. It preserves controls moved between groups or
out of a removed subtree, preventing native accessibility crashes on page
changes. The launcher regression suite exercises the consumer directly.
