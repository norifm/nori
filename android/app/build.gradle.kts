import java.util.Properties

plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.compose.compiler)
}

/** The builds with Stripe's payment sheet and plugins' USB devices: all but F-Droid's. */
val DIRECT_BUILDS = listOf("debug", "release", "perf", "nightly")

// nori ignores a result on purpose wherever a failure is not worth telling; Kotlin 2.5 warns about each.
kotlin { compilerOptions { freeCompilerArgs.add("-Xreturn-value-checker=disable") } }

android {
    namespace = "dev.nori.music.app"
    // The car's own API, for where its driver sits (ui/DriverSide.kt): present only on a car, and asked for there only.
    useLibrary("android.car", false)
    compileSdk {
        version = release(37) { minorApiLevel = 2 }
    }

    defaultConfig {
        applicationId = "dev.nori.music"
        minSdk = 26
        targetSdk = 36
        versionName = "1.4.0-beta.4"
        versionCode = 1040004
        // For checking the updater only: `-PpretendVersion=0.3.9` builds this as that older version (its code as
        // bump-version.sh makes it), so it finds the latest GitHub release newer and can install it in place.
        (project.findProperty("pretendVersion") as String?)?.let { v ->
            val (major, minor, patch) = v.substringBefore('-').split(".").map { it.toInt() }
            val beta = v.substringAfter("-beta.", "").toIntOrNull() ?: 99
            versionName = v
            versionCode = major * 1000000 + minor * 10000 + patch * 100 + beta
        }
        ndk { abiFilters += (project.findProperty("rustTargets") as String? ?: "arm64-v8a,x86_64").split(",") }
        // What About can say about this build beyond a version number: the commit it was cut from (shipping
        // builds only; debug keeps "" so moving HEAD does not invalidate :app:compileDebugKotlin or Gradle's
        // configuration cache), and the versions of what it is built on - the Rust crates read from Cargo.lock,
        // the Android ones from the version catalog - so they cannot drift from what was actually linked.
        buildConfigField("String", "GIT_SHA", "\"\"")
        // A store installs its updates (F-Droid): the app checks for none of its own.
        buildConfigField("boolean", "STORE", "false")
        val lock = rootProject.file("Cargo.lock").takeIf { it.exists() }?.readText().orEmpty()
        fun locked(crate: String): String =
            Regex("name = \"" + Regex.escape(crate) + "\"\nversion = \"([^\"]+)\"").find(lock)?.groupValues?.get(1) ?: ""
        val rust = listOf("uniffi", "rusqlite", "rustfft", "serde", "jni")
            .joinToString(";") { "$it=${locked(it)}" }
        val catalog = rootProject.file("gradle/libs.versions.toml").takeIf { it.exists() }?.readText().orEmpty()
        fun cat(key: String): String = Regex("(?m)^" + Regex.escape(key) + "\\s*=\\s*\"([^\"]+)\"").find(catalog)?.groupValues?.get(1) ?: ""
        val android = listOf("media3", "composeBom", "okhttp").joinToString(";") { "$it=${cat(it)}" }
        buildConfigField("String", "CORE_VERSIONS", "\"$rust;$android\"")
    }

    // Release signing: keystore.properties in the repo root (tools/release.sh creates one, with
    // nori-release.jks, on its first run), or KEYSTORE_FILE / KEYSTORE_PASSWORD / KEY_ALIAS /
    // KEY_PASSWORD in the environment. Without either it falls back to the debug key, so
    // `assembleRelease` always gives an installable APK - but one that cannot update a release build.
    val ksProps = Properties().apply {
        val f = rootProject.file("keystore.properties")
        if (f.exists()) f.inputStream().use { load(it) }
    }
    fun ks(name: String, env: String): String? = ksProps.getProperty(name) ?: System.getenv(env)
    val ksFile = ks("storeFile", "KEYSTORE_FILE")?.let { rootProject.file(it) }
    if (ksFile != null && ksFile.exists()) {
        signingConfigs {
            create("release") {
                storeFile = ksFile
                storePassword = ks("storePassword", "KEYSTORE_PASSWORD")
                keyAlias = ks("keyAlias", "KEY_ALIAS") ?: "nori"
                keyPassword = ks("keyPassword", "KEY_PASSWORD") ?: ks("storePassword", "KEYSTORE_PASSWORD")
            }
        }
    }

    val needsGitSha = gradle.startParameter.taskNames.isEmpty() ||
        gradle.startParameter.taskNames.any { !it.contains("Debug", ignoreCase = true) }
    val releaseGitSha = if (needsGitSha) {
        providers.exec {
            workingDir = rootProject.projectDir
            commandLine("git", "rev-parse", "--short=10", "HEAD")
            isIgnoreExitValue = true
        }.standardOutput.asText.map { it.trim() }.getOrElse("")
    } else ""

    buildTypes {
        getByName("debug") {
            // The sync runner resets only this disposable installation.
            val isolated = providers.gradleProperty("syncTest").isPresent
            if (isolated) applicationIdSuffix = ".synctest"
            manifestPlaceholders["debugLabel"] = if (isolated) "nori sync test" else "nori"
        }
        release {
            buildConfigField("String", "GIT_SHA", "\"$releaseGitSha\"")
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"))
            signingConfig = signingConfigs.findByName("release") ?: signingConfigs.getByName("debug")
        }
        // A release build with the recorder in it, for measuring on a real phone without adb
        // (docs/developers/building.md). Minified and not debuggable like a release, so what it measures is what
        // a release costs; installed beside the normal app under its own id and name.
        create("perf") {
            initWith(getByName("release"))
            applicationIdSuffix = ".perf"
            isDebuggable = false
            signingConfig = signingConfigs.getByName("debug")
            matchingFallbacks += "release"
        }
        // "nori nightly", built from master each night: a release build beside the real app, its own id and
        // name, so nothing of the installed app is touched. Signed as a release, so each night's updates it
        // in place.
        create("nightly") {
            initWith(getByName("release"))
            applicationIdSuffix = ".nightly"
            isDebuggable = false
            matchingFallbacks += "release"
        }
        // F-Droid's: the release under an id of its own (below), with nothing non-free in it (no Stripe: Support
        // pays on its web checkout) and no updater (F-Droid installs updates; src/fdroid drops the right to
        // install). F-Droid builds it from a tag and signs it with its own key. Plugin updates wait for the user.
        create("fdroid") {
            initWith(getByName("release"))
            buildConfigField("boolean", "STORE", "true")
            isDebuggable = false
            matchingFallbacks += "release"
        }
    }

    // The benchmarks: run over adb in a debug build (TestBridge), from the Performance page in a perf build.
    sourceSets {
        getByName("debug").kotlin.directories += "src/bench/kotlin"
        getByName("perf").kotlin.directories += "src/bench/kotlin"
        // The test bridge (TestBridge over adb, what it drives) is the debug build's alone (src/debug); the
        // release and perf builds get its empty twin, so they carry none of it. The perf build's self test
        // drives the app by itself and needs none of the bridge.
        getByName("release").kotlin.directories += "src/noTest/kotlin"
        getByName("perf").kotlin.directories += "src/noTest/kotlin"
        getByName("nightly").kotlin.directories += "src/noTest/kotlin"
        getByName("fdroid").kotlin.directories += "src/noTest/kotlin"
        // Stripe's payment sheet and plugins' USB, in every build but F-Droid's (src/fdroid has their stand-ins).
        for (type in DIRECT_BUILDS) {
            getByName(type).kotlin.directories += "src/stripe/kotlin"
            getByName(type).kotlin.directories += "src/usb/kotlin"
        }
        // The self test's plain logic (no Android in it): built into the perf build, and tested on the JVM
        // with the unit tests, which AGP runs for the debug build only.
        getByName("perf").kotlin.directories += "src/perf/logic"
        getByName("test").kotlin.directories += "src/perf/logic"
        getByName("test").kotlin.directories += "src/testPerf/kotlin"
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    // Code under test logs through android.util.Log, as in :core.
    testOptions { unitTests.isReturnDefaultValues = true }
    buildFeatures { compose = true; buildConfig = true }

    // Keep only nori's shipped locales (Chinese also by region, as libraries name it); third-party libraries (Stripe's sheet ships some 160) would only add weight.
    androidResources { localeFilters += listOf("en", "es", "pl", "b+zh+Hans", "b+zh+Hant", "zh-rCN", "zh-rTW", "zh-rHK") }

    packaging {
        resources.excludes += "/META-INF/{AL2.0,LGPL2.1}"
    }

    // The block AGP signs into an APK listing its dependencies, encrypted with Google's key: only Play reads it,
    // and F-Droid's scanner rejects it.
    dependenciesInfo {
        includeInApk = false
        includeInBundle = false
    }
}

// Source checks read these files directly, including the TestDriver twin missing from the debug classpath.
tasks.withType<Test>().configureEach {
    inputs.files(fileTree("src") {
        include("main/kotlin/**/*.kt", "main/res/values/themes.xml", "main/AndroidManifest.xml")
        include("debug/kotlin/**/TestDriver.kt", "noTest/kotlin/**/TestDriver.kt")
    }).withPathSensitivity(PathSensitivity.RELATIVE)
}

// A debug install runs its dex uncompiled, from the APK: stored, the dex is mapped as it is; compressed,
// every cold start inflates it first (a second of the first frame on the emulator, many on CI's). Releases
// are compiled as they install, and keep the smaller download.
androidComponents {
    onVariants(selector().withBuildType("debug")) { it.packaging.dex.useLegacyPackaging.set(false) }
    // F-Droid builds one APK per ABI, each with a versionCode of its own: the release's times ten plus the ABI's
    // place, 64-bit above 32-bit so a phone that runs both takes the 64-bit one. An APK of several ABIs adds 0.
    val abiPlace = listOf("armeabi-v7a", "arm64-v8a", "x86_64")
        .indexOf((project.findProperty("rustTargets") as String?)?.takeUnless { "," in it }) + 1
    onVariants(selector().withBuildType("fdroid")) { variant ->
        // On our own domain, as Flathub's. F-Droid's key could not update the GitHub release anyway, so the two
        // install side by side instead of one blocking the other.
        variant.applicationId.set("fm.nori.nori")
        val code = android.defaultConfig.versionCode!! * 10 + abiPlace
        variant.outputs.forEach { it.versionCode.set(code) }
    }
}

composeCompiler {
    stabilityConfigurationFiles.add(layout.projectDirectory.file("compose-stability.conf"))
}

dependencies {
    implementation(project(":core"))
    implementation(platform(libs.compose.bom))
    implementation(libs.androidx.core.ktx)
    implementation(libs.androidx.activity.compose)
    implementation(libs.androidx.navigation.compose)
    constraints {
        // Compose asks for 1.1, which ends the app when a back swipe reaches a menu that has just closed (#460):
        // Android hands the swipe to the menu's back input, already removed.
        implementation(libs.androidx.navigationevent)
    }
    implementation(libs.androidx.lifecycle.runtime.compose)
    implementation(libs.androidx.lifecycle.viewmodel.compose)
    implementation(libs.compose.ui)
    implementation(libs.compose.material3)
    // The Support page's payment sheet (cards, Google Pay, BLIK, Przelewy24, Revolut Pay, PayPal); not in
    // F-Droid's build.
    for (type in DIRECT_BUILDS) add("${type}Implementation", libs.stripe.paymentsheet)
    // The sign-in page through the profile's proxy (ProxyController).
    implementation(libs.androidx.webkit)
    // The perf build's self test: its plain logic is tested on the JVM (src/testPerf).
    testImplementation("junit:junit:4.13.2")
}
