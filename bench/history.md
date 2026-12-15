# Benchmark history

Every table here comes from `python bench/compare.py` (7 reps per side, sides alternating) on an Intel Core i5-10400 under Windows 10, Python 3.9.2, SimPy 4.0.2, Rust 1.100.1. Times are milliseconds.

## Baseline (radix queue, first working version)

```
workload    side              median ms    min ms    max ms  vs SimPy
---------------------------------------------------------------------
clock       simpy                616.78    594.01    668.44      1.0x
clock       dse-rs wait           10.49      9.31     13.61     58.8x
clock       dse-rs timeout        15.35     15.07     16.21     40.2x
            1000 processes x 300 waits; every sample returned (now, count, checksum) = (480.0000000000025, 1000, 389910.0)

handoff     simpy                574.25    559.41    625.53      1.0x
handoff     dse-rs wait           12.08     11.45     12.25     47.5x
handoff     dse-rs timeout        14.02     13.76     16.95     40.9x
            200 pairs x 750 events; every sample returned (now, count, checksum) = (750, 200, 56175000)

conditions  simpy               1323.24   1248.90   1507.14      1.0x
conditions  dse-rs wait           26.61     25.79     29.28     49.7x
conditions  dse-rs timeout        29.16     28.68     30.18     45.4x
            500 pairs x 200 any_of races; every sample returned (now, count, checksum) = (190.45, 50000, 50000)

interrupts  simpy                890.88    866.62   1042.05      1.0x
interrupts  dse-rs wait           10.82      9.77     18.44     82.4x
interrupts  dse-rs timeout        17.03     16.47     17.94     52.3x
            500 pairs x 200 interrupts; every sample returned (now, count, checksum) = (299, 500, 100000)

bank        simpy                339.39    333.94    361.50      1.0x
bank        dse-rs wait            7.93      6.53      8.08     42.8x
bank        dse-rs timeout         7.19      6.96      8.00     47.2x
            10 branches x 2000 customers, 3 tellers; every sample returned (now, count, checksum) = (2057.404100851858, 20000, 149339.8871535348)

jobs        simpy                442.71    437.44    508.77      1.0x
jobs        dse-rs wait            7.55      6.18      7.72     58.7x
jobs        dse-rs timeout         7.09      6.87      7.15     62.4x
            20000 jobs, 3 priorities, 2 preemptive slots; every sample returned (now, count, checksum) = (20098.42711330416, 2459, 200786151.20259252)

store       simpy                237.51    232.03    284.82      1.0x
store       dse-rs wait            5.39      4.46      5.74     44.0x
store       dse-rs timeout         5.16      5.07      5.30     46.1x
            10 producers x 2000 items, 10 consumers, capacity 5; every sample returned (now, count, checksum) = (2152.2642709308266, 20000, 20926318.34258954)

tank        simpy                239.53    232.61    254.10      1.0x
tank        dse-rs wait            5.65      4.67      5.92     42.4x
tank        dse-rs timeout         5.35      5.23      5.48     44.8x
            10 + 10 pumps x 2000 amounts; every sample returned (now, count, checksum) = (2215.181048479654, 19990, 21372559.95436126)

```
