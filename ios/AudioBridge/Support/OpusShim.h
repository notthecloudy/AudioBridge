#ifndef AB_OPUS_SHIM_H
#define AB_OPUS_SHIM_H

#ifdef __cplusplus
extern "C" {
#endif

/// Opaque libopus decoder. Forward-declared so this header does not need
/// `<opus.h>` and Swift imports the parameter as `OpaquePointer?`.
struct OpusDecoder;

/// Resets the decoder state. Kept in C so Swift never has to call the
/// variadic `opus_decoder_ctl` directly.
void ABOpusResetDecoder(struct OpusDecoder *decoder);

#ifdef __cplusplus
}
#endif

#endif /* AB_OPUS_SHIM_H */
