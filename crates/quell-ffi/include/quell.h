/*
 * Quell: real-time noise cancellation.
 *
 * One QuellDenoiser cleans one mono stream. Audio goes through it in frames
 * of exactly 10 ms (quell_frame_size() samples), and comes out 20 ms late,
 * or 10 ms with the statistical model. For several channels, use one denoiser
 * per channel.
 *
 *     QuellDenoiser *denoiser = quell_create(48000);
 *     size_t n = quell_frame_size(denoiser);           // 480
 *     while (read_frame(input, n)) {
 *         quell_process(denoiser, input, output);
 *         write_frame(output, n);
 *     }
 *     quell_destroy(denoiser);
 *
 * Processing a frame takes some microseconds and never allocates memory,
 * takes a lock or calls into the operating system, so it may be done on a
 * real-time audio thread. In an optimised build of the library it uses up
 * to 64 KiB of stack, with the statistical model up to 32 KiB.
 *
 * A denoiser must not be used from two threads at the same time; different
 * denoisers are independent. Link with libquell_ffi.
 */
#ifndef QUELL_H
#define QUELL_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Results of the functions that return int. */
#define QUELL_OK 0
#define QUELL_ERROR_NULL (-1)  /* A pointer argument was NULL. */
#define QUELL_ERROR_RANGE (-2) /* A value was out of range. */

/* How speech is told from noise, for quell_create_with_model(). */
#define QUELL_MODEL_NEURAL 0      /* Removes most noise, typing and music
                                     included, but not other voices, 20 ms of
                                     delay. */
#define QUELL_MODEL_STATISTICAL 1 /* Removes steady noise only, for a fraction
                                     of the work, 10 ms of delay. */

typedef struct QuellDenoiser QuellDenoiser;

/* The version of the library, such as "0.2.0". The string is static. */
const char *quell_version(void);

/* The instruction set the library selected on this machine, such as
 * "avx512", "avx2", "sse2" or "neon". The string is static. */
const char *quell_simd_backend(void);

/* 1 if audio at this sample rate can be processed, 0 if not. 8000, 16000,
 * 24000, 32000, 44100 and 48000 Hz are supported, among others. */
int quell_sample_rate_supported(uint32_t sample_rate);

/* Create a denoiser for one mono stream, with the neural model, noise
 * attenuated by up to 60 dB and rumble below 50 Hz cut. Returns NULL if the
 * sample rate is not supported, and only then: if the few kilobytes it needs
 * cannot be allocated, the library ends the process, as it does on an
 * internal error. */
QuellDenoiser *quell_create(uint32_t sample_rate);

/* The same with one of the QUELL_MODEL values; the statistical model
 * attenuates noise by up to 24 dB. Returns NULL if the sample rate is not
 * supported or the model is not known. */
QuellDenoiser *quell_create_with_model(uint32_t sample_rate, int model);

/* Free a denoiser. NULL is ignored. */
void quell_destroy(QuellDenoiser *denoiser);

/* The sample rate the denoiser was created for; 0 for NULL. */
uint32_t quell_sample_rate(const QuellDenoiser *denoiser);

/* Samples in one frame, which is 10 ms of audio; 0 for NULL. */
size_t quell_frame_size(const QuellDenoiser *denoiser);

/* Samples by which the output lags the input: 20 ms with the neural model,
 * 10 ms with the statistical one; 0 for NULL. */
size_t quell_latency(const QuellDenoiser *denoiser);

/* Set the most that noise is attenuated, from 0 to 100 dB. Less leaves more
 * of the background in place. May be changed at any time. */
int quell_set_attenuation_limit_db(QuellDenoiser *denoiser, float db);

/* Turn the cut of rumble below 50 Hz on (non-zero) or off (0). */
int quell_set_high_pass(QuellDenoiser *denoiser, int on);

/* Clean one frame of float samples in the range -1 to 1.
 *
 * `input` and `output` each hold quell_frame_size() samples. They may be the
 * same buffer; otherwise they must not overlap. Returns the probability,
 * from 0 to 1, that the frame holds speech, or a negative number if an
 * argument is NULL. */
float quell_process(QuellDenoiser *denoiser, const float *input, float *output);

/* The same for 16-bit samples. */
float quell_process_i16(QuellDenoiser *denoiser, const int16_t *input, int16_t *output);

/* Let the denoiser listen to `samples` float samples without producing
 * output, to learn the background noise before it has to clean anything.
 *
 * A new stream is assumed to open with noise alone, which costs the first
 * syllable when somebody is already speaking. Where the opening seconds are
 * at hand before they must be played, as with a file, pass them here first
 * and then process them as usual. Two or three seconds are enough. The
 * audio may be passed in consecutive pieces, but each piece must hold whole
 * frames (a multiple of quell_frame_size() samples): what is left over at
 * the end of a piece is dropped, so a piece shorter than one frame teaches
 * nothing although the call returns QUELL_OK.
 * Call this before the first frame or right after quell_reset(). */
int quell_prime(QuellDenoiser *denoiser, const float *audio, size_t samples);

/* Forget the stream: buffered audio and everything learned about the noise.
 * The settings are kept. */
int quell_reset(QuellDenoiser *denoiser);

#ifdef __cplusplus
}
#endif

#endif /* QUELL_H */
