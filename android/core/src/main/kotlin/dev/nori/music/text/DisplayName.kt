package dev.nori.music.text

/** Keep strong right-to-left text inside the name when mixing it with other display text. */
fun String.isolatedName(): String {
    var i = 0
    while (i < length) {
        val c = codePointAt(i)
        when (Character.getDirectionality(c)) {
            Character.DIRECTIONALITY_RIGHT_TO_LEFT, Character.DIRECTIONALITY_RIGHT_TO_LEFT_ARABIC ->
                return "\u2068$this\u2069"
        }
        i += Character.charCount(c)
    }
    return this
}
