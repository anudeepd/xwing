# Local benchmark results

Generated 2026-12-05T15:51:52Z on Mac18,5 (12 cores), load 2.52, 3.29, 2.78.

Loopback only; see benchmark/README.md for method. Error requests count real HTTP errors; oha deadline aborts are not failures.

## Startup (median of 5 cold starts)

| server | median ms | range |
| --- | ---: | ---: |
| rust | 59.2 | 55.9..541.2 |
| python | 170.9 | 162.3..334.3 |
| copyparty | 210.1 | 165.4..266.9 |

## small

| server | median req/s | range | error requests | RSS after runs MB | RSS sampled max MB |
| --- | ---: | ---: | ---: | ---: | ---: |
| rust | 64547.1 | 63260.0..65090.3 | 0 | 15.75 | 15.75 |
| python | 2195.9 | 2093.6..2284.4 | 0 | 95.640625 | 95.640625 |
| copyparty | 7392.9 | 7229.1..7444.7 | 0 | 44.890625 | 45.015625 |

## dir

| server | median req/s | range | error requests | RSS after runs MB | RSS sampled max MB |
| --- | ---: | ---: | ---: | ---: | ---: |
| rust | 114.9 | 110.1..125.8 | 0 | 49.296875 | 55.65625 |
| python | 0.6 | 0.5..0.6 | 0 | 142.125 | 143.109375 |
| copyparty | 13.3 | 13.0..14.6 | 0 | 108.09375 | 122.421875 |

## dirjson

| server | median req/s | range | error requests | RSS after runs MB | RSS sampled max MB |
| --- | ---: | ---: | ---: | ---: | ---: |
| rust | 118.5 | 97.6..121.4 | 0 | 45.796875 | 47.75 |
| python | 0.6 | 0.5..0.7 | 0 | 141.203125 | 142.546875 |

## large

| server | median req/s | range | error requests | RSS after runs MB | RSS sampled max MB |
| --- | ---: | ---: | ---: | ---: | ---: |
| rust | 53.0 | 46.2..55.5 | 0 | 14.453125 | 14.453125 |
| python | 0.9 | 0.7..0.9 | 0 | 83.890625 | 83.890625 |
| copyparty | 47.0 | 44.0..56.3 | 0 | 57.28125 | 57.390625 |

Large workload throughput (each request is 512 MiB):

| server | median MiB/s |
| --- | ---: |
| rust | 27136.0 |
| python | 460.8 |
| copyparty | 24064.0 |

