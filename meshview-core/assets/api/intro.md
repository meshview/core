Real-time data from a MeshCore mesh network: its nodes, the packets they send and the paths those packets take, as its observers hear them.

> Whoever uses these data, in an application, a map, a study or anywhere else, should credit {site} as their source.

## Conventions

- Everything is read-only and answered as JSON, errors too: `{"error": "..."}`, with 400 for a parameter that is not valid, 404 for something that is not there, 500 for a failure on the server's side and 503 while the database is not ready.
- No token or key is needed: whoever reaches the server can ask. A reverse proxy in front of it may ask for more.
- Times ending in `_us` are microseconds since the Unix epoch, as this server received or recorded them.

## Versions

This is version 1, under `/api/v1`. `/health`, `/version`, `/livez` and `/readyz` are outside any version.

## Examples

```sh
curl 'http://localhost:8082/api/v1/config'
curl 'http://localhost:8082/health'
```
