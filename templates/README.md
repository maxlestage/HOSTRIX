# Templates

Projects ready to deploy on HOSTRIX: copy one into a repository, link the
repository to an application, push. Each listens on `$PORT`, answers
`/health` and stops cleanly when HOSTRIX stops it.

| Template | What it is |
|---|---|
| `rust-api` | an HTTP API in Rust (axum) |
| `node-api` | an HTTP API in Node.js, without dependencies |
| `python-api` | an HTTP API in Python (Flask, served by gunicorn) |
| `go-api` | an HTTP API in Go, without dependencies |
| `php-site` | a PHP site, served by PHP's own server |
| `static-site` | plain files, served as they are |
| `rythme-app` | a Facile application, in Rythme |
| `rust-function` | a function in Rust, compiled to WebAssembly |

`hostrixd --template <name> <folder>` writes one into a folder;
`GET /v1/templates` lists them.
