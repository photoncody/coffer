# Reverse proxy

Coffer runs fine on its own (plain HTTP on port 8080), but for access from outside your network put it behind a reverse proxy that handles HTTPS. Whatever proxy you use:

1. Set `COFFER_BASE_URL` to the public address, e.g. `https://coffer.example.com`.
2. Set `COFFER_TRUSTED_PROXIES` to the address(es) your proxy connects from, so Coffer logs and rate-limits by the real client address. For a proxy container on the same Docker network, the network's range works, e.g. `172.16.0.0/12`.
3. Don't buffer or time out large downloads. Game archives are often tens of gigabytes.

Downloads support HTTP range requests, so an interrupted download resumes where it stopped instead of starting over, including through proxies that cut long connections.

## Nginx Proxy Manager (and NPMplus)

Add a **Proxy Host**:

| Field | Value |
|---|---|
| Domain Names | `coffer.example.com` |
| Scheme | `http` |
| Forward Hostname / IP | `coffer` (the container name, if NPM shares a Docker network with it) or the host's IP |
| Forward Port | `8080` |
| Block Common Exploits | on |
| Websockets Support | not needed |

On the **SSL** tab request a certificate and turn on **Force SSL**.

On the **Advanced** tab add:

```nginx
# Stream game downloads instead of buffering them to disk.
proxy_buffering off;
proxy_request_buffering off;
proxy_max_temp_file_size 0;
# Allow long downloads and, later, large save uploads.
proxy_read_timeout 3600s;
proxy_send_timeout 3600s;
client_max_body_size 0;
```

Coffer also sends `X-Accel-Buffering: no` on downloads, which tells nginx not to buffer them even without the first line.

## Traefik

With Traefik's Docker provider, add labels to the Coffer service (adjust the entry point and certificate resolver names to yours):

```yaml
services:
  coffer:
    image: ghcr.io/photoncody/coffer:latest
    # ... environment and volumes as in Getting started; no "ports" needed
    environment:
      COFFER_BASE_URL: https://coffer.example.com
      COFFER_TRUSTED_PROXIES: 172.16.0.0/12
    networks:
      - proxy
    labels:
      - traefik.enable=true
      - traefik.http.routers.coffer.rule=Host(`coffer.example.com`)
      - traefik.http.routers.coffer.entrypoints=websecure
      - traefik.http.routers.coffer.tls.certresolver=letsencrypt
      - traefik.http.services.coffer.loadbalancer.server.port=8080

networks:
  proxy:
    external: true
```

Traefik streams responses by default. If you use a `buffering` middleware, don't apply it to Coffer.

## Running under a sub-path

Coffer can live under a path such as `https://example.com/coffer`. Set `COFFER_BASE_URL` to that address and have the proxy forward the path **unchanged** (don't strip the prefix). With Traefik: ``rule=Host(`example.com`) && PathPrefix(`/coffer`)``. Register `https://example.com/coffer/auth/oidc/callback` as the redirect URI.

## Without a proxy

For use inside your network only, publish the port and set `COFFER_BASE_URL` to `http://<server-ip>:8080`. Sign-in cookies are then sent without the `Secure` flag, because there is no HTTPS.
