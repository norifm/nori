package dev.nori.music.app.vm

internal fun downloadLocationLabel(
    volumes: Map<String, String>?, selected: String, internalLabel: String, unavailable: String,
): String? = when {
    selected.isEmpty() -> internalLabel
    volumes == null -> null
    else -> volumes[selected] ?: unavailable
}

internal fun canChooseDownloadLocation(api: Int, volumes: Map<String, String>?, selected: String): Boolean =
    volumes != null && (api >= 30 || volumes.isNotEmpty() || selected.isNotEmpty())

// Shared locations belong to the system picker. The app storage menu
// only needs the phone and mounted private card directories.
internal fun appStorageOptions(volumes: Map<String, String>?, device: String): List<SettingOption> = buildList {
    add(SettingOption(device, ""))
    volumes?.forEach { (path, label) ->
        if (!path.isPublicDownloadFolder()) add(SettingOption(label, path))
    }
}

internal fun String.isPublicDownloadFolder() = startsWith("content://")

internal sealed interface DownloadLocationChange {
    data class Move(val path: String, val files: List<String>, val publicLabel: String?) : DownloadLocationChange
    data class Keep(val path: String, val label: String) : DownloadLocationChange
    data object Unsupported : DownloadLocationChange
}
