import java.util.Properties

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
}

val signingProps = Properties().apply {
    System.getenv("OSMINIAI_MINI_SIGNING_PROPS")?.let {
        val source = file(it).canonicalFile
        require(!source.toPath().startsWith(rootDir.parentFile.canonicalFile.toPath())) {
            "Keep Mini signing properties outside the repository"
        }
        source.inputStream().use { stream -> load(stream) }
    }
}
fun signingValue(key: String) = (System.getenv(key) ?: signingProps.getProperty(key))?.takeIf { it.isNotBlank() }

android {
    namespace = "org.osminiai.mini"
    compileSdk = 35

    defaultConfig {
        applicationId = "org.osminiai.mini"
        minSdk = 26
        targetSdk = 35
        versionCode = 30
        versionName = "1.9.30"
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
    }

    val releaseKey = signingConfigs.create("release") {
        storeFile = signingValue("OSMINIAI_MINI_KEYSTORE")?.let { file(it) }
        storePassword = signingValue("OSMINIAI_MINI_STORE_PASSWORD")
        keyAlias = signingValue("OSMINIAI_MINI_KEY_ALIAS")
        keyPassword = signingValue("OSMINIAI_MINI_KEY_PASSWORD")
    }
    val configured = releaseKey.run { listOf(storeFile, storePassword, keyAlias, keyPassword).all { it != null } }
    // CI can build an unsigned release APK (OSMINIAI_MINI_ALLOW_UNSIGNED_RELEASE=1) to be
    // signed later with the original Mini release key. Without this flag, missing credentials fail the build.
    val allowUnsigned = System.getenv("OSMINIAI_MINI_ALLOW_UNSIGNED_RELEASE") == "1" && !configured
    tasks.matching { it.name == "preReleaseBuild" }.configureEach {
        doFirst {
            check(configured || allowUnsigned) { "Missing Mini release signing credentials. Set OSMINIAI_MINI_KEYSTORE, OSMINIAI_MINI_STORE_PASSWORD, OSMINIAI_MINI_KEY_ALIAS and OSMINIAI_MINI_KEY_PASSWORD or OSMINIAI_MINI_SIGNING_PROPS." }
        }
    }
    buildTypes {
        release {
            signingConfig = if (allowUnsigned) null else releaseKey
            isMinifyEnabled = false
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
        }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions {
        jvmTarget = "17"
    }
    buildFeatures {
        compose = true
        buildConfig = true
    }
    testOptions {
        unitTests.isReturnDefaultValues = true
    }
    packaging {
        resources.excludes += "/META-INF/{AL2.0,LGPL2.1}"
    }
}

dependencies {
    check(file("libs/minitailnet.aar").isFile) { "Missing minitailnet.aar. Run tailnet/build.sh from the repository root first." }
    implementation(files("libs/minitailnet.aar"))
    val composeBom = platform("androidx.compose:compose-bom:2024.10.01")
    implementation(composeBom)
    implementation("androidx.core:core-ktx:1.13.1")
    implementation("androidx.activity:activity-compose:1.9.3")
    implementation("androidx.lifecycle:lifecycle-runtime-ktx:2.8.7")
    implementation("androidx.lifecycle:lifecycle-runtime-compose:2.8.7")
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.ui:ui-graphics")
    implementation("androidx.compose.foundation:foundation")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.material:material-icons-extended")
    implementation("com.squareup.okhttp3:okhttp:4.12.0")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.8.1")
    implementation("com.journeyapps:zxing-android-embedded:4.3.0")

    testImplementation("junit:junit:4.13.2")
    testImplementation("org.json:json:20240303")
    testImplementation("org.jetbrains.kotlinx:kotlinx-coroutines-test:1.8.1")

    androidTestImplementation(composeBom)
    androidTestImplementation("androidx.compose.ui:ui-test-junit4")
    androidTestImplementation("androidx.test:core:1.6.1")
    androidTestImplementation("androidx.test.ext:junit:1.2.1")
    androidTestImplementation("androidx.test:runner:1.6.2")
    androidTestImplementation("androidx.test:rules:1.6.1")
    androidTestImplementation("androidx.test.espresso:espresso-intents:3.6.1")
    debugImplementation("androidx.compose.ui:ui-test-manifest")
}
