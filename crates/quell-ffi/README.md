# quell-ffi

The engine for C, and for every language that can call C: Swift, Kotlin, Go,
Python, C#, Node.

```bash
cargo build --release -p quell-ffi
```

That makes a shared and a static library in `target/release`.
[`quell.h`](include/quell.h) has the functions and what they promise.

```c
#include "quell.h"

QuellDenoiser *denoiser = quell_create(48000);
size_t n = quell_frame_size(denoiser);          /* 480 samples, 10 ms */
while (read_frame(input, n)) {
    quell_process(denoiser, input, output);
    write_frame(output, n);
}
quell_destroy(denoiser);
```

[Guide to the
library](../../docs/library.md#from-c-and-from-anything-that-can-call-c)
