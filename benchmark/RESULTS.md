# Local benchmark results

Generated 2026-12-05T14:49:29Z on Mac18,5 (12 cores), load 1.29, 2.64, 3.27.

Loopback only; see benchmark/README.md for method. Error requests count real HTTP errors; oha deadline aborts are not failures.

## Startup (median of 5 cold starts)

| server | median ms | range |
| --- | ---: | ---: |
| rust | 59.5 | 56.7..506.8 |
| python | 173.8 | 173.1..333.8 |
| copyparty | 152.5 | 132.7..207.7 |

## small

| server | median req/s | range | error requests | RSS after runs MB | RSS sampled max MB |
| --- | ---: | ---: | ---: | ---: | ---: |
| rust | 64099.1 | 62461.8..67320.1 | 0 | 16.671875 | 16.671875 |
| python | 2271.2 | 2265.6..2277.0 | 0 | 99.921875 | 99.921875 |
| copyparty | 7247.8 | 7242.3..7258.3 | 0 | 59.1875 | 59.3125 |

## dir

| server | median req/s | range | error requests | RSS after runs MB | RSS sampled max MB |
| --- | ---: | ---: | ---: | ---: | ---: |
| rust | 121.3 | 110.1..123.3 | 0 | 61.5625 | 61.5625 |
| python | 0.8 | 0.5..0.9 | 0 | 146.3125 | 151.171875 |
| copyparty | 13.5 | 13.2..15.8 | 0 | 140.0625 | 140.203125 |

## dirjson

| server | median req/s | range | error requests | RSS after runs MB | RSS sampled max MB |
| --- | ---: | ---: | ---: | ---: | ---: |
| rust | 124.4 | 109.0..127.3 | 0 | 54.859375 | 54.859375 |
| python | 0.6 | 0.5..0.7 | 0 | 139.75 | 141.609375 |

## large

| server | median req/s | range | error requests | RSS after runs MB | RSS sampled max MB |
| --- | ---: | ---: | ---: | ---: | ---: |
| rust | 52.7 | 44.6..52.7 | 0 | 14.4375 | 14.4375 |
| python | 0.9 | 0.7..0.9 | 0 | 83.40625 | 83.328125 |
| copyparty | 45.9 | 45.6..54.6 | 0 | 57.265625 | 57.375 |

Large workload throughput (each request is 512 MiB):

| server | median MiB/s |
| --- | ---: |
| rust | 26982.4 |
| python | 460.8 |
| copyparty | 23500.8 |

