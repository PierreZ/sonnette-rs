# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.0] - 2026-12-31

### 🚀 Features

- A check of the storage can be good for a while ([#133](https://github.com/PierreZ/sonnette-rs/pull/133))
- An allocator notices that it missed a list of the ring ([#120](https://github.com/PierreZ/sonnette-rs/pull/120))
- A node that asks a ring of roots ([#118](https://github.com/PierreZ/sonnette-rs/pull/118))
- A node that asks the allocator above it for its capacity ([#111](https://github.com/PierreZ/sonnette-rs/pull/111))
- An allocator whose capacity is a lease from another one ([#110](https://github.com/PierreZ/sonnette-rs/pull/110))
- Clients of a ring of allocators, and resources that move ([#109](https://github.com/PierreZ/sonnette-rs/pull/109))
- Leases that survive a restart, in a storage that the program implements ([#105](https://github.com/PierreZ/sonnette-rs/pull/105))
- Choose the allocator that owns a resource on a ring ([#107](https://github.com/PierreZ/sonnette-rs/pull/107))
- Check the tenant quota and the machine limit in one acquire ([#101](https://github.com/PierreZ/sonnette-rs/pull/101))
- Limit a machine from its usage percentage ([#100](https://github.com/PierreZ/sonnette-rs/pull/100))
- Expose when work can start, who holds what, and the weights ([#56](https://github.com/PierreZ/sonnette-rs/pull/56))
- Add the sonnette crate, with an example ([#53](https://github.com/PierreZ/sonnette-rs/pull/53))
- Decide several resources together in the allocator ([#93](https://github.com/PierreZ/sonnette-rs/pull/93))
- Dominant resource fairness between the claims of a group ([#68](https://github.com/PierreZ/sonnette-rs/pull/68))
- Add the client ([#51](https://github.com/PierreZ/sonnette-rs/pull/51))
- Add the RefreshPolicy trait and Doorman's timing ([#50](https://github.com/PierreZ/sonnette-rs/pull/50))
- Add learning mode after a restart ([#49](https://github.com/PierreZ/sonnette-rs/pull/49))
- Add the FallbackPolicy trait and its three modes ([#48](https://github.com/PierreZ/sonnette-rs/pull/48))
- Add the allocator ([#47](https://github.com/PierreZ/sonnette-rs/pull/47))
- Add the LocalLimiter trait and the token bucket ([#46](https://github.com/PierreZ/sonnette-rs/pull/46))
- Add the ProportionalShare algorithm ([#45](https://github.com/PierreZ/sonnette-rs/pull/45))
- Add the FairShare algorithm ([#44](https://github.com/PierreZ/sonnette-rs/pull/44))
- Add the messages and the resource configuration ([#43](https://github.com/PierreZ/sonnette-rs/pull/43))
- Add the lease store trait and the in-memory store ([#42](https://github.com/PierreZ/sonnette-rs/pull/42))
- Add the Algorithm and Weights traits, None and Static ([#41](https://github.com/PierreZ/sonnette-rs/pull/41))
- Add the time, quantity and identifier traits ([#39](https://github.com/PierreZ/sonnette-rs/pull/39))

### 🐛 Bug Fixes

- Ask again after 5 s for what has no grant yet ([#130](https://github.com/PierreZ/sonnette-rs/pull/130))

### 📚 Documentation

- The design matches the code, and every mechanism has a source ([#132](https://github.com/PierreZ/sonnette-rs/pull/132))
- An example with a ring of allocators ([#121](https://github.com/PierreZ/sonnette-rs/pull/121))
- Examples of several resources for sonnette-core and sonnette ([#116](https://github.com/PierreZ/sonnette-rs/pull/116))
- An example with a tree of allocators ([#113](https://github.com/PierreZ/sonnette-rs/pull/113))

### 🧪 Testing

- Simulate a ring of allocators ([#114](https://github.com/PierreZ/sonnette-rs/pull/114))
- Correct the rounding bound of dominant resource fairness ([#92](https://github.com/PierreZ/sonnette-rs/pull/92))
- Run the core end to end, and add an example ([#52](https://github.com/PierreZ/sonnette-rs/pull/52))

### ⚙️ Miscellaneous Tasks

- Create the workspace, the toolchain pin and the three crates ([#35](https://github.com/PierreZ/sonnette-rs/pull/35))

