import java.util.Properties

// SeeAgents for Android: a Trusted Web Activity around the phone web app the relay serves.
// The app is Chrome showing https://<relayHost>/ full screen (Web Push, storage and the
// service worker work as in Chrome). Without Chrome it falls back to a WebView.
plugins {
    id("com.android.application")
}

val relayHost = (project.findProperty("relayHost") as String?)?.trim().orEmpty()
require(Regex("^[a-z0-9.-]+$").matches(relayHost)) { "relayHost must be a plain host name" }

android {
    namespace = "com.seeagents.phone"
    compileSdk = 36

    defaultConfig {
        applicationId = "com.seeagents.phone"
        minSdk = 24
        targetSdk = 36
        versionCode = 1
        versionName = "1.0.0"
        manifestPlaceholders["relayHost"] = relayHost
        resValue(
            "string",
            "asset_statements",
            """[{\"relation\": [\"delegate_permission/common.handle_all_urls\"], """ +
                """\"target\": {\"namespace\": \"web\", \"site\": \"https://$relayHost\"}}]""",
        )
    }

    // Release signing comes from android/keystore.properties (not in git):
    // storeFile=..., storePassword=..., keyAlias=..., keyPassword=...
    val keyProps = rootProject.file("keystore.properties")
    if (keyProps.exists()) {
        val p = Properties().apply { keyProps.inputStream().use { load(it) } }
        signingConfigs.create("release") {
            storeFile = rootProject.file(p.getProperty("storeFile"))
            storePassword = p.getProperty("storePassword")
            keyAlias = p.getProperty("keyAlias")
            keyPassword = p.getProperty("keyPassword")
        }
        buildTypes.getByName("release").signingConfig = signingConfigs.getByName("release")
    }

    buildTypes {
        release {
            isMinifyEnabled = false
        }
    }
    buildFeatures {
        resValues = true
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

dependencies {
    implementation("com.google.androidbrowserhelper:androidbrowserhelper:2.6.2")
}
