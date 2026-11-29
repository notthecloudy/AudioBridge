#include "OpusShim.h"

#include <opus.h>
#include <stddef.h>

void ABOpusResetDecoder(struct OpusDecoder *decoder) {
    if (decoder == NULL) {
        return;
    }
    (void)opus_decoder_ctl((OpusDecoder *)decoder, OPUS_RESET_STATE);
}
