/*
 * Quell: real-time noise and echo cancellation.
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
 * To take out the echo of a loudspeaker as well, turn that on with
 * quell_set_echo_cancellation(), and say with quell_play() what is played.
 * To make a voice sound better, whatever microphone it comes through, call
 * quell_set_voice_enhancement().
 *
 * Processing a frame takes some microseconds and never allocates memory,
 * takes a lock or calls into the operating system, so it may be done on a
 * real-time audio thread. In an optimised build of the library it uses up
 * to 64 KiB of stack, with the statistical model up to 48 KiB.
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

/* Turn echo cancellation on (non-zero) or off (0). It is off at first. It
 * takes the echo of a loudspeaker out of the microphone, provided that
 * quell_play() is told what the loudspeaker plays. Turning it on allocates
 * about 200 KiB, turning it off frees them, so do neither on a real-time
 * audio thread.
 *
 * Decide before the first frame if you can: with the neural model a voice is
 * a little softer in the second after a change. A headset has no echo; leave
 * it off there. */
int quell_set_echo_cancellation(QuellDenoiser *denoiser, int on);

/* Make the voice sound better, whatever microphone it comes through (non-zero),
 * or not (0). It is off at first. While somebody speaks, the denoiser learns
 * how this voice sounds, and brings it closer to what voices naturally sound
 * like and to a level of -20 dBFS; it softens sharp s sounds and keeps every
 * sample 1 dB below full scale. A good microphone at a good level stays almost
 * as it is. With the statistical model, which takes typing for speech, a quiet
 * voice is lifted by 10 dB at the most, else by 18 dB. The level is right
 * after about three seconds of speech, the tone after about ten.
 *
 * In a pause, nothing is lifted. This voice may be 8 dB softer for a while and
 * is still lifted. Others in the room are lifted only if they come close to
 * that, or if they talk for more than some ten seconds while it is silent.
 *
 * This adds no delay and may be changed at any time, on a real-time audio
 * thread as well: it fades in or out within 100 ms. quell_reset() forgets the
 * voice; call it when somebody else is going to speak, or into another
 * microphone. Without that, a voice that is suddenly much quieter is taken for
 * somebody in the background for the first ten seconds of speech or more. */
int quell_set_voice_enhancement(QuellDenoiser *denoiser, int on);

/* Let only the voice at the microphone through (non-zero), or everybody's (0).
 * It is off at first. The denoiser learns how loud the voice is, and while
 * nothing comes within 7 dB of that for half a second, the output goes silent:
 * other people in the room or a television are gone in the pauses of the
 * voice, if they are well softer than it. A sudden whisper is cut off as well,
 * and a word that begins very softly can lose a little of its beginning.
 *
 * This adds no delay and may be changed at any time, on a real-time audio
 * thread as well. quell_reset() forgets the voice. */
int quell_set_only_near(QuellDenoiser *denoiser, int on);

/* Say what the loudspeaker plays during the next frame of the microphone:
 *
 *     quell_play(denoiser, from_far_end);
 *     quell_process(denoiser, microphone, to_far_end);
 *
 * `played` holds quell_frame_size() float samples; mix several loudspeaker
 * channels to one. Without this call before a frame, the loudspeaker counts
 * as silent during it. The sound may reach the microphone up to 1.2 seconds
 * later, the canceller finds out when, but it must not reach it earlier:
 * hand it over at the latest when it is played; see quell_echo_ahead(). Both
 * signals have to run on the same clock, give or take 100 parts in a million. Does nothing while echo
 * cancellation is off. */
int quell_play(QuellDenoiser *denoiser, const float *played);

/* The same for 16-bit samples. */
int quell_play_i16(QuellDenoiser *denoiser, const int16_t *played);

/* By how many frames more the microphone has to be held back, because the echo
 * turned out, in the last call of quell_process(), to come before the signal
 * given to quell_play() that it stems from; 0 otherwise, and for NULL. Such
 * an echo is not removed. Add this to what the microphone is held back by
 * already: it is at most 4 at a time, and 5 in total are enough. As long as
 * nobody does, this is said again several times a second. Do not act on it
 * while people hear themselves from the loudspeaker: their own voice would be
 * taken out as an echo. */
size_t quell_echo_ahead(const QuellDenoiser *denoiser);

/* Clean one frame of float samples in the range -1 to 1.
 *
 * `input` and `output` each hold quell_frame_size() samples. They may be the
 * same buffer; otherwise they must not overlap. Returns the probability,
 * from 0 to 1, that the frame holds speech, or a negative number if an
 * argument is NULL. With echo cancellation, only the neural model tells the
 * voice at the microphone from one that comes out of the loudspeaker: with
 * the statistical one both count, even though the echo is removed. */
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
 * With echo cancellation, pass one frame at a time, each after the
 * quell_play() with what was played during it.
 * Call this before the first frame or right after quell_reset(). */
int quell_prime(QuellDenoiser *denoiser, const float *audio, size_t samples);

/* Forget the stream: buffered audio and everything learned about the noise.
 * The settings are kept. */
int quell_reset(QuellDenoiser *denoiser);

#ifdef __cplusplus
}
#endif

#endif /* QUELL_H */
