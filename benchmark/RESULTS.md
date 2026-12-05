# Local benchmark results

Generated 2026-12-05T13:47:15Z on Mac18,5 (12 cores), load 4.27, 6.28, 5.50.

Loopback only; see benchmark/README.md for method. Error requests count real HTTP errors; oha deadline aborts are not failures.

## Startup (median of 5 cold starts)

| server | median ms | range |
| --- | ---: | ---: |
| rust | 56.1 | 54.0..61.3 |
| python | 172.5 | 171.2..233.2 |
| copyparty | 134.8 | 133.6..196.3 |

## small

| server | median req/s | range | error requests | RSS after runs MB | RSS sampled max MB |
| --- | ---: | ---: | ---: | ---: | ---: |
| rust | 64508.8 | 64001.6..67124.5 | 0 | 16.328125 | 16.328125 |
| python | 2269.6 | 2267.6..2282.8 | 0 | 101.671875 | 101.671875 |
| copyparty | 7495.7 | 7485.8..7501.7 | 0 | 59.109375 | 59.234375 |

## dir

| server | median req/s | range | error requests | RSS after runs MB | RSS sampled max MB |
| --- | ---: | ---: | ---: | ---: | ---: |
| rust | 120.9 | 117.1..123.3 | 0 | 108.828125 | 108.828125 |
| python | 2.0 | 2.0..2.0 | 0 | 383.8125 | 383.78125 |
| copyparty | 9.6 | 9.6..10.0 | 0 | 200.59375 | 200.703125 |

## dirjson

| server | median req/s | range | error requests | RSS after runs MB | RSS sampled max MB |
| --- | ---: | ---: | ---: | ---: | ---: |
| rust | 125.3 | 118.7..127.1 | 0 | 93.203125 | 93.203125 |
| python | 2.0 | 2.0..2.0 | 0 | 378.734375 | 378.640625 |
| copyparty | 9.6 | 9.4..9.8 | 0 | 193.4375 | 193.546875 |

## large

| server | median req/s | range | error requests | RSS after runs MB | RSS sampled max MB |
| --- | ---: | ---: | ---: | ---: | ---: |
| rust | 37.4 | 33.3..39.1 | 0 | 14.734375 | 14.734375 |
| python | 1.0 | 0.8..1.0 | 0 | 83.703125 | 83.703125 |
| copyparty | 43.7 | 42.8..48.5 | 0 | 57.1875 | 60.28125 |

Large workload throughput (each request is 512 MiB):

| server | median MiB/s |
| --- | ---: |
| rust | 19148.8 |
| python | 512.0 |
| copyparty | 22374.4 |

