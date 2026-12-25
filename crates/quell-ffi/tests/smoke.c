/* A C program that uses every function of quell.h. Built and run by
 * tests/c_api.rs; prints "ok" when everything behaved. */
#include "quell.h"

#include <stdio.h>
#include <string.h>

#define CHECK(condition)                                                       \
    do {                                                                       \
        if (!(condition)) {                                                    \
            fprintf(stderr, "line %d: %s\n", __LINE__, #condition);            \
            return 1;                                                          \
        }                                                                      \
    } while (0)

static uint64_t state = 88172645463325252u;

/* Uniform noise between -0.1 and 0.1. */
static float noise(void) {
    state ^= state << 13;
    state ^= state >> 7;
    state ^= state << 17;
    return ((float)(state >> 40) / 16777216.0f - 0.5f) * 0.2f;
}

int main(void) {
    CHECK(strlen(quell_version()) > 0);
    CHECK(strlen(quell_simd_backend()) > 0);
    CHECK(quell_sample_rate_supported(16000) == 1);
    CHECK(quell_sample_rate_supported(11025) == 0);
    CHECK(quell_create(11025) == NULL);

    QuellDenoiser *denoiser = quell_create(16000);
    CHECK(denoiser != NULL);
    CHECK(quell_latency(denoiser) == 320);
    quell_destroy(denoiser);
    CHECK(quell_create_with_model(16000, 7) == NULL);

    denoiser = quell_create_with_model(16000, QUELL_MODEL_STATISTICAL);
    CHECK(denoiser != NULL);
    size_t n = quell_frame_size(denoiser);
    CHECK(n == 160);
    CHECK(quell_sample_rate(denoiser) == 16000);
    CHECK(quell_latency(denoiser) == 160);
    CHECK(quell_set_attenuation_limit_db(denoiser, 500.0f) == QUELL_ERROR_RANGE);
    CHECK(quell_set_attenuation_limit_db(denoiser, 30.0f) == QUELL_OK);
    CHECK(quell_set_high_pass(denoiser, 0) == QUELL_OK);
    CHECK(quell_set_high_pass(NULL, 0) == QUELL_ERROR_NULL);

    /* Steady noise ends up close to 30 dB down. */
    float input[160], output[160];
    double energy_in = 0.0, energy_out = 0.0;
    for (int frame = 0; frame < 400; frame++) {
        for (size_t i = 0; i < n; i++) {
            input[i] = noise();
        }
        float speech = quell_process(denoiser, input, output);
        CHECK(speech >= 0.0f && speech <= 1.0f);
        if (frame >= 300) {
            CHECK(speech < 0.5f);
            for (size_t i = 0; i < n; i++) {
                energy_in += (double)input[i] * input[i];
                energy_out += (double)output[i] * output[i];
            }
        }
    }
    CHECK(energy_out < energy_in / 300.0);
    CHECK(energy_out > energy_in / 3000.0);

    /* In place, and with 16-bit samples. */
    CHECK(quell_process(denoiser, input, input) >= 0.0f);
    int16_t pcm[160];
    for (size_t i = 0; i < n; i++) {
        pcm[i] = (int16_t)(noise() * 32767.0f);
    }
    int16_t cleaned[160];
    CHECK(quell_process_i16(denoiser, pcm, cleaned) >= 0.0f);
    CHECK(quell_process_i16(denoiser, pcm, pcm) >= 0.0f);
    CHECK(quell_process(denoiser, NULL, output) < 0.0f);
    CHECK(quell_process_i16(NULL, pcm, pcm) < 0.0f);

    /* A fresh start that has heard the noise first suppresses at once. */
    CHECK(quell_reset(denoiser) == QUELL_OK);
    float opening[160 * 200];
    for (size_t i = 0; i < sizeof opening / sizeof opening[0]; i++) {
        opening[i] = noise();
    }
    CHECK(quell_prime(denoiser, opening, sizeof opening / sizeof opening[0]) == QUELL_OK);
    CHECK(quell_prime(denoiser, NULL, 0) == QUELL_ERROR_NULL);
    energy_in = 0.0;
    energy_out = 0.0;
    for (int frame = 0; frame < 20; frame++) {
        for (size_t i = 0; i < n; i++) {
            input[i] = noise();
        }
        CHECK(quell_process(denoiser, input, output) >= 0.0f);
        if (frame >= 2) {
            for (size_t i = 0; i < n; i++) {
                energy_in += (double)input[i] * input[i];
                energy_out += (double)output[i] * output[i];
            }
        }
    }
    CHECK(energy_out < energy_in / 100.0);

    /* What a loudspeaker plays, and a microphone hears 20 ms later, goes
     * away. */
    CHECK(quell_play(denoiser, input) == QUELL_OK);
    CHECK(quell_set_echo_cancellation(denoiser, 1) == QUELL_OK);
    CHECK(quell_reset(denoiser) == QUELL_OK);
    float played[3][160];
    memset(played, 0, sizeof played);
    energy_in = 0.0;
    energy_out = 0.0;
    for (int frame = 0; frame < 500; frame++) {
        float *now = played[frame % 3], *before = played[(frame + 1) % 3];
        /* Bursts, which would not pass for steady noise. */
        float level = frame / 7 % 3 == 0 ? 3.0f : 0.0f;
        for (size_t i = 0; i < n; i++) {
            input[i] = 0.5f * before[i];
            now[i] = level * noise();
        }
        CHECK(quell_play(denoiser, now) == QUELL_OK);
        CHECK(quell_process(denoiser, input, output) >= 0.0f);
        if (frame >= 300) {
            for (size_t i = 0; i < n; i++) {
                energy_in += (double)input[i] * input[i];
                energy_out += (double)output[i] * output[i];
            }
        }
    }
    CHECK(energy_out < energy_in / 200.0);
    CHECK(quell_echo_ahead(denoiser) == 0);
    CHECK(quell_echo_ahead(NULL) == 0);
    CHECK(quell_play_i16(denoiser, pcm) == QUELL_OK);
    CHECK(quell_play(denoiser, NULL) == QUELL_ERROR_NULL);
    CHECK(quell_play(NULL, input) == QUELL_ERROR_NULL);
    CHECK(quell_play_i16(NULL, pcm) == QUELL_ERROR_NULL);
    CHECK(quell_set_echo_cancellation(denoiser, 0) == QUELL_OK);
    CHECK(quell_set_echo_cancellation(NULL, 0) == QUELL_ERROR_NULL);

    /* The largest samples end up 1 dB below full scale. */
    CHECK(quell_set_voice_enhancement(denoiser, 1) == QUELL_OK);
    CHECK(quell_set_voice_enhancement(NULL, 1) == QUELL_ERROR_NULL);
    for (int frame = 0; frame < 100; frame++) {
        for (size_t i = 0; i < n; i++) {
            input[i] = (i / 20 + (size_t)frame / 9) % 2 ? 1.0f : -1.0f;
        }
        CHECK(quell_process(denoiser, input, output) >= 0.0f);
        for (size_t i = 0; frame >= 15 && i < n; i++) {
            CHECK(output[i] <= 0.892f && output[i] >= -0.892f);
        }
    }
    CHECK(quell_set_voice_enhancement(denoiser, 0) == QUELL_OK);
    CHECK(quell_set_only_near(denoiser, 1) == QUELL_OK);
    CHECK(quell_set_only_near(NULL, 1) == QUELL_ERROR_NULL);
    CHECK(quell_set_only_near(denoiser, 0) == QUELL_OK);

    quell_destroy(denoiser);
    quell_destroy(NULL);
    puts("ok");
    return 0;
}
