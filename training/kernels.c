/* The network of model.py and the loss of train.py, both with their gradients.
 *
 * PyTorch takes the whole recording through one operation after the other and
 * writes down everything in between. Here one frame at a time goes through a
 * whole block, so that what it needs stays in the first cache: the same
 * numbers in less than half the time. kernels.py compiles this file on first
 * use, and kernels_test.py compares it with PyTorch.
 *
 * Within the network arrays are [frames][bands][channels]. The numbers of
 * bands, of hidden values and of channels in a group are multiples of 16.
 */
#include <math.h>
#include <stdlib.h>
#include <string.h>

#define RESTRICT __restrict__

/* ---- Matrix products ---- */

/* Blocks of a product hold as many rows as there are registers for. */
#if defined(__AVX512F__)
#define LANES 16
#define TALL 12
#define EVEN 0, 16, 1, 17, 2, 18, 3, 19, 4, 20, 5, 21, 6, 22, 7, 23
#define ODD 8, 24, 9, 25, 10, 26, 11, 27, 12, 28, 13, 29, 14, 30, 15, 31
#elif defined(__AVX__)
#define LANES 8
#define TALL 6
#define EVEN 0, 8, 1, 9, 2, 10, 3, 11
#define ODD 4, 12, 5, 13, 6, 14, 7, 15
#else
#define LANES 4
#define TALL 6
#define EVEN 0, 4, 1, 5
#define ODD 2, 6, 3, 7
#endif
typedef float vec __attribute__((vector_size(4 * LANES), aligned(4), may_alias));
typedef int ivec __attribute__((vector_size(4 * LANES)));

static inline __attribute__((always_inline)) void tile(const long rows, const long wide, long inner,
                                                       const float *a, long ar, long ak,
                                                       const float *b, long bs, float *c, long cs) {
    vec s[TALL][2];
#pragma GCC unroll 16
    for (long i = 0; i < rows; i++)
#pragma GCC unroll 2
        for (long j = 0; j < wide; j++) s[i][j] = *(vec *)(c + i * cs + j * LANES);
    for (long k = 0; k < inner; k++) {
        vec w[2];
#pragma GCC unroll 2
        for (long j = 0; j < wide; j++) w[j] = *(vec *)(b + k * bs + j * LANES);
#pragma GCC unroll 16
        for (long i = 0; i < rows; i++)
#pragma GCC unroll 2
            for (long j = 0; j < wide; j++) s[i][j] += a[i * ar + k * ak] * w[j];
    }
#pragma GCC unroll 16
    for (long i = 0; i < rows; i++)
#pragma GCC unroll 2
        for (long j = 0; j < wide; j++) *(vec *)(c + i * cs + j * LANES) = s[i][j];
}

/* c[rows][cols] += a[rows][inner] * b[inner][cols]. The numbers of a are `ar`
 * apart from row to row and `ak` within a row, so that a can also be a matrix
 * turned on its side. `cols` is a multiple of 16. */
static void multiply(long rows, long cols, long inner, const float *a, long ar, long ak,
                     const float *b, long bs, float *c, long cs) {
    for (long j = 0, wide; j < cols; j += wide * LANES) {
        wide = cols - j >= 2 * LANES ? 2 : 1;
        for (long i = 0; i < rows; i += TALL) {
            const float *from = a + i * ar;
            float *to = c + i * cs + j;
#define ROWS(r)                                                                  \
    case r:                                                                      \
        if (wide == 2) tile(r, 2, inner, from, ar, ak, b + j, bs, to, cs);       \
        else tile(r, 1, inner, from, ar, ak, b + j, bs, to, cs);                 \
        break;
            switch (rows - i < TALL ? rows - i : TALL) {
                ROWS(1) ROWS(2) ROWS(3) ROWS(4) ROWS(5) ROWS(6)
#if TALL > 6
                ROWS(7) ROWS(8) ROWS(9) ROWS(10) ROWS(11) ROWS(12)
#endif
            }
#undef ROWS
        }
    }
}

/* b[j][i] = a[i][j]. Both sizes are multiples of 16. */
static void transpose(long rows, long cols, const float *a, long as, float *b, long bs) {
    for (long i = 0; i < rows; i += LANES)
        for (long j = 0; j < cols; j += LANES) {
            vec from[LANES], to[LANES];
            for (long k = 0; k < LANES; k++) from[k] = *(vec *)(a + (i + k) * as + j);
            for (long pass = 1; pass < LANES; pass *= 2) {
                for (long k = 0; k < LANES / 2; k++) {
                    vec x = from[k], y = from[k + LANES / 2];
#ifdef __clang__
                    to[2 * k] = __builtin_shufflevector(x, y, EVEN);
                    to[2 * k + 1] = __builtin_shufflevector(x, y, ODD);
#else
                    to[2 * k] = __builtin_shuffle(x, y, (ivec){EVEN});
                    to[2 * k + 1] = __builtin_shuffle(x, y, (ivec){ODD});
#endif
                }
                memcpy(from, to, sizeof to);
            }
            for (long k = 0; k < LANES; k++) *(vec *)(b + (j + k) * bs + i) = from[k];
        }
}

/* ---- Element by element ---- */

static inline float logistic(float x) {
    /* 2^t from the exponent and a polynomial for the fraction */
    float t = fminf(fmaxf(-x, -60.0f), 60.0f) * 1.44269504f;
    int whole = (int)(t + 127.5f);
    float f = t - (float)(whole - 127);
    float power = 1.0f + f * (0.693147207f + f * (0.240226507f + f * (0.0555040865f
                       + f * (0.00961813f + f * (0.00133335581f + f * 0.000154035304f)))));
    float two;
    whole <<= 23;
    memcpy(&two, &whole, 4);
    return 1.0f / (1.0f + power * two);
}

static inline float bend(float x) { /* PyTorch calls this hardswish */
    return x * fminf(fmaxf(x + 3.0f, 0.0f), 6.0f) * (1.0f / 6.0f);
}

static inline float slope(float x) {
    return x <= -3.0f ? 0.0f : x >= 3.0f ? 1.0f : x * (1.0f / 3.0f) + 0.5f;
}

/* Every row of y is that of x with a mean square of one. */
static void unit(long rows, long d, const float *RESTRICT x, float *RESTRICT y, float *RESTRICT s) {
    for (long i = 0; i < rows; i++, x += d, y += d) {
        float sum = 0.0f;
        for (long k = 0; k < d; k++) sum += x[k] * x[k];
        s[i] = 1.0f / sqrtf(sum / (float)d + 1e-5f);
        for (long k = 0; k < d; k++) y[k] = x[k] * s[i];
    }
}

/* Adds the gradient of x to gx, given that of y. */
static void unit_back(long rows, long d, const float *RESTRICT y, const float *RESTRICT s,
                      const float *RESTRICT gy, float *RESTRICT gx) {
    for (long i = 0; i < rows; i++, y += d, gy += d, gx += d) {
        float along = 0.0f;
        for (long k = 0; k < d; k++) along += gy[k] * y[k];
        along /= (float)d;
        for (long k = 0; k < d; k++) gx[k] += s[i] * (gy[k] - along * y[k]);
    }
}

static void add(long n, const float *RESTRICT x, float *RESTRICT sum) {
    for (long k = 0; k < n; k++) sum[k] += x[k];
}

/* ---- The network ---- */

/* The names are those of model.py. */
struct sizes {
    long examples, frames, bins, bands, reach, widest, dim, blocks, hidden, groups, zones, taps, age, ahead;
    float silence, level_rate, quiet;
};

/* The weights in the order in which PyTorch lists them. */
struct weights {
    float *voice, *voice_bias, *encode, *encode_bias, *blocks, *decode, *decode_bias;
    long size;
};

struct block {
    float *down, *up, *bias, *matrix, *offset, *forget, *reset;
};

static long block_size(const struct sizes *z) {
    return z->hidden * (2 * z->groups * z->bands + z->dim) + z->dim * (3 * z->zones * z->dim + 5);
}

static struct weights lay_out(const struct sizes *z, float *all) {
    struct weights w;
    w.voice = all;
    w.voice_bias = w.voice + z->bands * z->dim;
    w.encode = w.voice_bias + 1;
    w.encode_bias = w.encode + z->bands * 3 * z->reach * z->dim;
    w.blocks = w.encode_bias + z->bands * z->dim;
    w.decode = w.blocks + z->blocks * block_size(z);
    w.decode_bias = w.decode + z->bands * z->dim * 2 * z->taps * z->widest;
    w.size = w.decode_bias + z->bands * 2 * z->taps * z->widest - all;
    return w;
}

static struct block one_block(const struct sizes *z, struct weights w, long index) {
    struct block b;
    b.down = w.blocks + index * block_size(z);
    b.up = b.down + z->groups * z->hidden * z->bands;
    b.bias = b.up + z->groups * z->bands * z->hidden;
    b.matrix = b.bias + z->hidden * z->dim;
    b.offset = b.matrix + 3 * z->zones * z->dim * z->dim;
    b.forget = b.offset + 3 * z->dim;
    b.reset = b.forget + z->dim;
    return b;
}

/* What the way back has to know of an example: the features, what comes out of
 * the last block and its scale, the memory of every block at the start, then
 * every frame of every block. */
struct state {
    float *features, *x, *scale, *before, *frames;
};

struct frame {
    float *y, *x, *fresh, *memory, *keep, *show, *hidden, *y_scale, *x_scale;
};

static long frame_size(const struct sizes *z) {
    return 6 * z->bands * z->dim + z->hidden * z->dim + 2 * z->bands;
}

/* How many numbers the state of one example takes. Without a way back two
 * frames are kept, the present one and the one before. */
long network_state(const struct sizes *z, long keep) {
    return z->frames * (3 * z->bins + z->bands * (z->dim + 1)) + z->blocks * z->bands * z->dim
           + (keep ? z->blocks * z->frames : 2) * frame_size(z);
}

static struct state open_state(const struct sizes *z, float *all) {
    struct state s;
    s.features = all;
    s.x = s.features + z->frames * 3 * z->bins;
    s.scale = s.x + z->frames * z->bands * z->dim;
    s.before = s.scale + z->frames * z->bands;
    s.frames = s.before + z->blocks * z->bands * z->dim;
    return s;
}

static struct frame one_frame(const struct sizes *z, struct state s, long index) {
    long one = z->bands * z->dim;
    struct frame f;
    f.y = s.frames + index * frame_size(z);
    f.x = f.y + one;
    f.fresh = f.x + one;
    f.memory = f.fresh + one;
    f.keep = f.memory + one;
    f.show = f.keep + one;
    f.hidden = f.show + one;
    f.y_scale = f.hidden + z->hidden * z->dim;
    f.x_scale = f.y_scale + z->bands;
    return f;
}

/* `carry` holds the usual level and how many frames it is the mean of. */
static void features(const struct sizes *z, const float *RESTRICT spectrum, float *RESTRICT out,
                     float *RESTRICT carry) {
    const float hop = (float)(z->bins - 1);
    float level = carry[0];
    for (long j = 0; j < z->frames; j++, spectrum += 2 * z->bins, out += 3 * z->bins) {
        float sum = 0.0f;
        for (long i = 0; i < z->bins; i++) {
            float re = spectrum[2 * i], im = spectrum[2 * i + 1];
            out[i] = sqrtf(sqrtf(sqrtf((re * re + im * im) / hop + z->silence)));
            sum += out[i];
        }
        float now = sum / (float)z->bins;
        if (carry[1] == 0.0f || now > z->quiet) {
            float step = 1.0f / (carry[1] += 1.0f);
            level += (now - level) * (step > z->level_rate ? step : z->level_rate);
        }
        float all = 1.0f / level, turn = all * sqrtf(1.0f / hop);
#pragma GCC ivdep
        for (long i = 0; i < z->bins; i++) {
            float root = out[i], of = turn / (root * root * root);
            out[i] = root * all;
            out[z->bins + i] = spectrum[2 * i] * of;
            out[2 * z->bins + i] = spectrum[2 * i + 1] * of;
        }
    }
    carry[0] = level;
}

/* `x` is what goes into the block and becomes what comes out. */
static void block_forward(const struct sizes *z, struct block w, struct frame f, const float *last,
                          float *RESTRICT x, float *RESTRICT work) {
    long b = z->bands, d = z->dim, h = z->hidden, c = d / z->groups;
    unit(b, d, x, f.y, f.y_scale);
    memcpy(f.hidden, w.bias, h * d * sizeof(float));
    for (long g = 0; g < z->groups; g++) {
        float *RESTRICT v = f.hidden + g * h * c;
        multiply(h, c, b, w.down + g * h * b, b, 1, f.y + g * c, d, v, c);
        for (long k = 0; k < h * c; k++) work[k] = bend(v[k]);
        multiply(b, c, h, w.up + g * b * h, h, 1, work, c, x + g * c, d);
    }
    memcpy(f.x, x, b * d * sizeof(float));
    float *u = work + b * d;
    unit(b, d, x, work, f.x_scale);
    for (long i = 0; i < b; i++) memcpy(u + i * 3 * d, w.offset, 3 * d * sizeof(float));
    const long zone = b / z->zones;
    for (long i = 0; i < z->zones; i++)
        multiply(zone, 3 * d, d, work + i * zone * d, d, 1, w.matrix + i * 3 * d * d, 3 * d,
                 u + i * zone * 3 * d, 3 * d);
    for (long i = 0; i < b; i++) {
        const float *uz = u + i * 3 * d, *uf = uz + d, *ur = uf + d, *old = last + i * d;
        float *fresh = f.fresh + i * d, *memory = f.memory + i * d, *xi = x + i * d;
        float *keeps = f.keep + i * d, *shows = f.show + i * d;
#pragma GCC ivdep
        for (long k = 0; k < d; k++) {
            float keep = logistic(uf[k] + w.forget[k] * old[k]);
            float show = logistic(ur[k] + w.reset[k] * old[k]);
            float now = keep * (old[k] - uz[k]) + uz[k];
            fresh[k] = uz[k];
            keeps[k] = keep;
            shows[k] = show;
            memory[k] = now;
            xi[k] = show * (now - xi[k]) + xi[k];
        }
    }
}

/* `gx` is the gradient of what comes out and becomes that of what goes in,
 * `back` that of the memory. `turned` is w.matrix on its side. */
static void block_backward(const struct sizes *z, struct block w, const float *turned,
                           struct frame f, const float *last, float *RESTRICT gx, float *back,
                           struct block grad, float *RESTRICT work) {
    long b = z->bands, d = z->dim, h = z->hidden, c = d / z->groups, one = b * d;
    float *gu = work, *y = gu + 3 * one, *gy = y + one;
    for (long i = 0; i < b; i++) {
        const float *memory = f.memory + i * d, *keep = f.keep + i * d, *show = f.show + i * d;
        const float *fresh = f.fresh + i * d, *x = f.x + i * d, *old = last + i * d;
        float *guz = gu + i * 3 * d, *guf = guz + d, *gur = guf + d;
        float *g = gx + i * d, *gm = back + i * d, *yi = y + i * d, scale = f.x_scale[i];
#pragma GCC ivdep
        for (long k = 0; k < d; k++) {
            float dm = g[k] * show[k] + gm[k];
            float dr = g[k] * (memory[k] - x[k]) * show[k] * (1.0f - show[k]);
            float df = dm * (old[k] - fresh[k]) * keep[k] * (1.0f - keep[k]);
            guz[k] = dm * (1.0f - keep[k]);
            guf[k] = df;
            gur[k] = dr;
            g[k] *= 1.0f - show[k];
            gm[k] = dm * keep[k] + df * w.forget[k] + dr * w.reset[k];
            grad.forget[k] += df * old[k];
            grad.reset[k] += dr * old[k];
            yi[k] = x[k] * scale;
        }
        add(3 * d, guz, grad.offset);
    }
    const long zone = b / z->zones;
    memset(gy, 0, one * sizeof(float));
    for (long i = 0; i < z->zones; i++) {
        multiply(d, 3 * d, zone, y + i * zone * d, 1, d, gu + i * zone * 3 * d, 3 * d,
                 grad.matrix + i * 3 * d * d, 3 * d);
        multiply(zone, d, 3 * d, gu + i * zone * 3 * d, 3 * d, 1, turned + i * 3 * d * d, d,
                 gy + i * zone * d, d);
    }
    unit_back(b, d, y, f.x_scale, gy, gx);

    float *RESTRICT gv = work + one, *RESTRICT bent = gv + h * c, *RESTRICT side = bent + h * c;
    memset(work, 0, one * sizeof(float));
    for (long g = 0; g < z->groups; g++) {
        const float *RESTRICT v = f.hidden + g * h * c;
        for (long k = 0; k < h * c; k++) bent[k] = bend(v[k]);
        transpose(h, c, bent, c, side, h);
        multiply(b, h, c, gx + g * c, d, 1, side, h, grad.up + g * b * h, h);
        memset(gv, 0, h * c * sizeof(float));
        multiply(h, c, b, w.up + g * b * h, 1, h, gx + g * c, d, gv, c);
        for (long k = 0; k < h * c; k++) gv[k] *= slope(v[k]);
        add(h * c, gv, grad.bias + g * h * c);
        transpose(b, c, f.y + g * c, d, side, b);
        multiply(h, b, c, gv, c, 1, side, b, grad.down + g * h * b, b);
        multiply(b, c, h, w.down + g * h * b, 1, b, gv, c, work + g * c, d);
    }
    unit_back(b, d, f.y, f.y_scale, work, gx);
}

static long whole_vectors(long n) { return (n + 15) / 16 * 16; }

/* The frequencies that band `b` sees: its own and one more on each side. */
static long seen(const struct sizes *z, long first, long width, long *low) {
    *low = first > 0 ? first - 1 : 0;
    long high = first + width + 1;
    return (high < z->bins ? high : z->bins) - *low;
}

/* `spectrum` is [examples][frames][bins][2]; `out` and `voice` are `ahead`
 * frames shorter. The states are needed again on the way back. `carry` is what
 * the audio before left behind: per example the level, the number of frames
 * so far and the memory of every block. It is brought up to date. `heard`,
 * which may be missing, is added to what the first block gets:
 * [examples][frames][bands][dim]. */
void network_forward(const struct sizes *z, const long *widths, float *all, const float *spectrum,
                     const float *heard, float *out, float *voice, float *states, float *carry, long keep) {
    const struct weights w = lay_out(z, all);
    const long T = z->frames, B = z->bands, d = z->dim, one = B * d, late = T - z->ahead;
#pragma omp parallel for schedule(static)
    for (long n = 0; n < z->examples; n++) {
        const struct state s = open_state(z, states + n * network_state(z, keep));
        const float *in = spectrum + n * T * z->bins * 2;
        float *to = out + n * late * z->bins * 2, *speaking = voice + n * late;
        float *work = malloc((4 * one + z->hidden * d) * sizeof(float));
        float *now = carry + n * (2 + z->blocks * one);
        features(z, in, s.features, now);
        now += 2;
        memcpy(s.before, now, z->blocks * one * sizeof(float));
        for (long j = 0; j < T; j++) memcpy(s.x + j * one, w.encode_bias, one * sizeof(float));
        if (heard)
            for (long j = 0; j < T; j++) add(one, heard + (n * T + j) * one, s.x + j * one);
        for (long b = 0, first = 1, low; b < B; first += widths[b++]) {
            long count = seen(z, first, widths[b], &low);
            for (long part = 0; part < 3; part++)
                multiply(T, d, count, s.features + part * z->bins + low, 3 * z->bins, 1,
                         w.encode + (3 * b + part) * z->reach * d, d, s.x + b * d, one);
        }
        for (long k = 0; k < z->blocks; k++) {
            const float *last = s.before + k * one;
            for (long j = 0; j < T; j++) {
                struct frame f = one_frame(z, s, keep ? k * T + j : j & 1);
                block_forward(z, one_block(z, w, k), f, last, s.x + j * one, work);
                last = f.memory;
            }
            memcpy(now + k * one, last, one * sizeof(float));
        }
        for (long j = 0; j < T; j++) {
            memcpy(work, s.x + j * one, one * sizeof(float));
            unit(B, d, work, s.x + j * one, s.scale + j * B);
        }
        free(work);

        const float *x = s.x + z->ahead * one;
        for (long j = 0; j < late; j++) {
            float sum = 0.0f;
            for (long k = 0; k < one; k++) sum += x[j * one + k] * w.voice[k];
            speaking[j] = sum / (float)B + *w.voice_bias;
            to[j * z->bins * 2] = to[j * z->bins * 2 + 1] = 0.0f;
        }
        const long most = 2 * z->taps * z->widest, wide = whole_vectors(most);
        float *matrix = calloc(d * wide, sizeof(float)), *taps = malloc(late * wide * sizeof(float));
        for (long b = 0, first = 1; b < B; first += widths[b++]) {
            const long used = 2 * z->taps * widths[b], cols = whole_vectors(used);
            for (long k = 0; k < d; k++)
                memcpy(matrix + k * wide, w.decode + (b * d + k) * most, most * sizeof(float));
            for (long j = 0; j < late; j++)
                memcpy(taps + j * wide, w.decode_bias + b * most, most * sizeof(float));
            multiply(late, cols, d, x + b * d, one, 1, matrix, wide, taps, wide);
            for (long j = 0; j < late; j++)
                for (long i = 0; i < widths[b]; i++) {
                    const float *c = taps + j * wide + 2 * z->taps * i;
                    float re = 0.0f, im = 0.0f;
                    for (long k = 0; k < z->taps; k++) {
                        long from = j + z->ahead - z->age - k;
                        if (from < 0) break;
                        const float *a = in + 2 * (from * z->bins + first + i);
                        re += c[2 * k] * a[0] - c[2 * k + 1] * a[1];
                        im += c[2 * k] * a[1] + c[2 * k + 1] * a[0];
                    }
                    to[2 * (j * z->bins + first + i)] = re;
                    to[2 * (j * z->bins + first + i) + 1] = im;
                }
        }
        free(matrix);
        free(taps);
    }
}

static void example_backward(const struct sizes *z, const long *widths, struct weights w,
                             const float *turned, struct state s, const float *in,
                             const float *gout, const float *gvoice, float *gheard, struct weights grad) {
    const long T = z->frames, B = z->bands, d = z->dim, one = B * d, late = T - z->ahead;
    float *gx = calloc(T * one, sizeof(float));
    const float *x = s.x + z->ahead * one;
    float *g = gx + z->ahead * one;
    for (long j = 0; j < late; j++) {
        float of = gvoice[j] / (float)B;
        for (long k = 0; k < one; k++) {
            g[j * one + k] = of * w.voice[k];
            grad.voice[k] += of * x[j * one + k];
        }
        *grad.voice_bias += gvoice[j];
    }

    const long most = 2 * z->taps * z->widest, wide = whole_vectors(most);
    float *matrix = calloc(d * wide, sizeof(float)), *side = malloc(d * wide * sizeof(float));
    float *gtaps = calloc(late * wide, sizeof(float));
    for (long b = 0, first = 1; b < B; first += widths[b++]) {
        const long used = 2 * z->taps * widths[b], cols = whole_vectors(used);
        for (long j = 0; j < late; j++) {
            float *RESTRICT c = gtaps + j * wide;
            memset(c + used, 0, (cols - used) * sizeof(float));
            for (long i = 0; i < widths[b]; i++) {
                const float *o = gout + 2 * (j * z->bins + first + i);
                for (long k = 0; k < z->taps; k++) {
                    long from = j + z->ahead - z->age - k;
                    const float none[2] = {0.0f, 0.0f};
                    const float *a = from < 0 ? none : in + 2 * (from * z->bins + first + i);
                    c[2 * (i * z->taps + k)] = o[0] * a[0] + o[1] * a[1];
                    c[2 * (i * z->taps + k) + 1] = o[1] * a[0] - o[0] * a[1];
                }
            }
            add(used, c, grad.decode_bias + b * most);
        }
        for (long k = 0; k < d; k++)
            memcpy(matrix + k * wide, w.decode + (b * d + k) * most, most * sizeof(float));
        transpose(d, cols, matrix, wide, side, d);
        multiply(late, d, used, gtaps, wide, 1, side, d, g + b * d, one);
        memset(matrix, 0, d * wide * sizeof(float));
        multiply(d, cols, late, x + b * d, 1, one, gtaps, wide, matrix, wide);
        for (long k = 0; k < d; k++) add(used, matrix + k * wide, grad.decode + (b * d + k) * most);
    }
    free(matrix);
    free(side);
    free(gtaps);

    float *work = malloc((5 * one + 3 * z->hidden * d) * sizeof(float));
    float *back = malloc(one * sizeof(float));
    for (long j = 0; j < T; j++) {
        memcpy(work, gx + j * one, one * sizeof(float));
        memset(gx + j * one, 0, one * sizeof(float));
        unit_back(B, d, s.x + j * one, s.scale + j * B, work, gx + j * one);
    }
    for (long k = z->blocks - 1; k >= 0; k--) {
        memset(back, 0, one * sizeof(float));
        for (long j = T - 1; j >= 0; j--) {
            const float *last = j ? one_frame(z, s, k * T + j - 1).memory : s.before + k * one;
            block_backward(z, one_block(z, w, k), turned + k * z->zones * 3 * d * d, one_frame(z, s, k * T + j),
                           last, gx + j * one, back, one_block(z, grad, k), work);
        }
    }
    free(work);
    free(back);

    if (gheard) memcpy(gheard, gx, T * one * sizeof(float));
    for (long j = 0; j < T; j++) add(one, gx + j * one, grad.encode_bias);
    for (long b = 0, first = 1, low; b < B; first += widths[b++]) {
        long count = seen(z, first, widths[b], &low);
        for (long part = 0; part < 3; part++)
            multiply(count, d, T, s.features + part * z->bins + low, 1, 3 * z->bins, gx + b * d, one,
                     grad.encode + (3 * b + part) * z->reach * d, d);
    }
    free(gx);
}

/* From the gradients of what came out to those of the weights and of `heard`. */
void network_backward(const struct sizes *z, const long *widths, float *all, const float *spectrum,
                      float *states, const float *gout, const float *gvoice, float *gradient,
                      float *gheard) {
    const struct weights w = lay_out(z, all);
    const long T = z->frames, late = T - z->ahead, matrix = 3 * z->dim * z->dim;
    float *turned = malloc(z->blocks * z->zones * matrix * sizeof(float));
    for (long k = 0; k < z->blocks * z->zones; k++)
        transpose(z->dim, 3 * z->dim, one_block(z, w, k / z->zones).matrix + k % z->zones * matrix,
                  3 * z->dim, turned + k * matrix, z->dim);
    memset(gradient, 0, w.size * sizeof(float));
#pragma omp parallel
    {
        float *own = calloc(w.size, sizeof(float));
#pragma omp for schedule(static)
        for (long n = 0; n < z->examples; n++)
            example_backward(z, widths, w, turned, open_state(z, states + n * network_state(z, 1)),
                             spectrum + n * T * z->bins * 2, gout + n * late * z->bins * 2,
                             gvoice + n * late, gheard ? gheard + n * T * z->bands * z->dim : 0,
                             lay_out(z, own));
#pragma omp critical
        add(w.size, own, gradient);
        free(own);
    }
    free(turned);
}

/* The running mean of `now`, [examples][frames], as `features` takes it. */
void usual(long examples, long frames, float level_rate, float quiet, const float *now, float *carry,
           float *level) {
    for (long n = 0; n < examples; n++, carry += 2)
        for (long j = 0; j < frames; j++, now++) {
            if (carry[1] == 0.0f || *now > quiet) {
                float step = 1.0f / (carry[1] += 1.0f);
                carry[0] += (*now - carry[0]) * (step > level_rate ? step : level_rate);
            }
            *level++ = carry[0];
        }
}

/* ---- The loss ---- */

/* The distance between two sets of spectra whose magnitudes are compressed to
 * |z| ** 0.25, as a mean per example, and its gradient:
 *
 *     size * (|a| - |b|)^2 (1 + lost where |a| < |b|) + value * |a - b|^2
 *
 * times the weight of the frequency. Each example holds `rows` spectra of
 * `width` pairs of real and imaginary part. */
void distance(long n, long rows, long width, float size, float value, float lost,
              const float *RESTRICT weight, const float *RESTRICT a, const float *RESTRICT b,
              float *RESTRICT loss, float *RESTRICT gradient) {
    const float share = 1.0f / (float)(rows * width);
#pragma omp parallel for schedule(static)
    for (long i = 0; i < n; i++) {
        double total = 0.0;
        for (long j = 0; j < rows; j++) {
            const float *ai = a + 2 * (i * rows + j) * width, *bi = b + 2 * (i * rows + j) * width;
            float *gi = gradient + 2 * (i * rows + j) * width;
            float sum = 0.0f;
#pragma GCC ivdep
            for (long k = 0; k < width; k++) {
                float ar = ai[2 * k], aj = ai[2 * k + 1], br = bi[2 * k], bj = bi[2 * k + 1];
                float pa = ar * ar + aj * aj + 1e-9f, pb = br * br + bj * bj + 1e-9f;
                float ra = sqrtf(pa), rb = sqrtf(pb);
                float sa = sqrtf(sqrtf(ra)), sb = sqrtf(sqrtf(rb));
                /* z * turn has the direction of z and the size |z| ** 0.25 */
                float ta = sa / ra, tb = sb / rb;
                float dr = ar * ta - br * tb, dj = aj * ta - bj * tb, ds = sa - sb;
                float w = size * (ds < 0.0f ? 1.0f + lost : 1.0f), of = weight[k];
                sum += of * (w * ds * ds + value * (dr * dr + dj * dj));
                /* d sa / d z = 0.25 sa / pa z;  d ta / d z = -0.75 ta / pa z */
                float inner = (ar * dr + aj * dj) * ta / pa;
                float along = (0.5f * w * ds * sa - 1.5f * value * inner * pa) / pa;
                gi[2 * k] = share * of * (along * ar + 2.0f * value * dr * ta);
                gi[2 * k + 1] = share * of * (along * aj + 2.0f * value * dj * ta);
            }
            total += sum;
        }
        loss[i] = (float)(total * share);
    }
}
