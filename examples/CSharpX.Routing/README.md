# CSharpX.Routing

This source library maps GET, POST, PUT and DELETE requests to delegates
and coordinates concurrent handler tasks on a native HTTP listener.
See the [routing guide](../../docs/routing.md) for installation, a runnable
application and matching rules. [StoreApi](../StoreApi/README.md) demonstrates
concurrent writes to SQLite.

In a source checkout, run `cargo test --locked --test routing` to build and
install the library as a package and exercise handlers in both native profiles.
