import java.util.Properties

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
    id("io.github.takahirom.roborazzi")
}

// Assinatura de release: defina BEZRA_KEYSTORE/BEZRA_KEYSTORE_PASSWORD/BEZRA_KEY_ALIAS/BEZRA_KEY_PASSWORD
// (ou keystore.properties). Sem isso, o release é assinado com a chave de debug — instalável
// normalmente, mas sem atualizações automáticas pela Play Store.
val keyProps = Properties().apply {
    val f = rootProject.file("keystore.properties")
    if (f.exists()) f.inputStream().use { load(it) }
}
fun secret(name: String): String? = System.getenv(name) ?: keyProps.getProperty(name)

android {
    namespace = "br.com.bezratech.mic"
    compileSdk = 36

    defaultConfig {
        applicationId = "br.com.bezratech.mic"
        minSdk = 26
        targetSdk = 36
        versionCode = 15
        versionName = "1.4.1"
        // SHA-256 do certificado oficial de release (BEZRA_RELEASE_CERT_SHA256 ou -PBEZRA_RELEASE_CERT_SHA256).
        // Com ele, a atualização pelo app recusa APK assinado por outra chave em vez de sugerir reinstalar.
        // Vazio (builds locais/PR): mantém o comportamento antigo.
        val releaseCert = (System.getenv("BEZRA_RELEASE_CERT_SHA256")
            ?: project.findProperty("BEZRA_RELEASE_CERT_SHA256")?.toString()
            ?: "").lowercase().filter { it in '0'..'9' || it in 'a'..'f' }
        require(releaseCert.isEmpty() || releaseCert.length == 64) { "BEZRA_RELEASE_CERT_SHA256 precisa ter 64 dígitos hexadecimais" }
        buildConfigField("String", "RELEASE_CERT_SHA256", "\"$releaseCert\"")
    }

    signingConfigs {
        create("release") {
            val ks = secret("BEZRA_KEYSTORE")
            if (ks != null && file(ks).exists()) {
                storeFile = file(ks)
                storePassword = secret("BEZRA_KEYSTORE_PASSWORD")
                keyAlias = secret("BEZRA_KEY_ALIAS")
                keyPassword = secret("BEZRA_KEY_PASSWORD")
            } else {
                // não falha (builds locais/CI de PR), mas deixa claro: este APK não atualiza um release oficial
                logger.warn("Bezra Mic: BEZRA_KEYSTORE ausente, release assinado com a chave de DEBUG")
                val debug = getByName("debug")
                storeFile = debug.storeFile
                storePassword = debug.storePassword
                keyAlias = debug.keyAlias
                keyPassword = debug.keyPassword
            }
        }
    }

    // Duas distribuições do mesmo app (mesmo applicationId e mesma chave, então dá para trocar de
    // uma para a outra sem desinstalar):
    // - github: APK do site/GitHub, com a atualização pelo próprio app.
    // - play: Google Play. A política da Play proíbe o app se atualizar por fora da loja, então esta
    //   versão não tem o atualizador nem as permissões de instalar/desinstalar pacotes; quem atualiza é a Play.
    flavorDimensions += "loja"
    productFlavors {
        create("github") {
            dimension = "loja"
            isDefault = true
            buildConfigField("boolean", "SELF_UPDATE", "true")
        }
        create("play") {
            dimension = "loja"
            buildConfigField("boolean", "SELF_UPDATE", "false")
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
            signingConfig = signingConfigs.getByName("release")
        }
        debug {
            applicationIdSuffix = ".debug"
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
        // o servidor de rede roda em teste na JVM: stubs do Android retornam valores padrão
        unitTests.isReturnDefaultValues = true
        unitTests.isIncludeAndroidResources = true
        unitTests.all {
            it.environment("BEZRA_PROBE", System.getenv("BEZRA_PROBE") ?: "")
            it.environment("BEZRA_VIDEO_PROBE", System.getenv("BEZRA_VIDEO_PROBE") ?: "")
            it.environment("BEZRA_PROBE_SECS", System.getenv("BEZRA_PROBE_SECS") ?: "3")
            it.environment("BEZRA_SERVE_SECS", System.getenv("BEZRA_SERVE_SECS") ?: "0")
            it.environment("BEZRA_SERVE_LOG", System.getenv("BEZRA_SERVE_LOG") ?: "/tmp/bezra-serve.log")
            it.systemProperty("robolectric.dependency.repo.url", "https://maven-central.storage-download.googleapis.com/maven2")
        }
    }
    packaging {
        resources.excludes += "/META-INF/{AL2.0,LGPL2.1}"
    }
}

dependencies {
    val composeBom = platform("androidx.compose:compose-bom:2024.12.01")
    implementation(composeBom)
    implementation("androidx.core:core-ktx:1.20.0")
    implementation("androidx.activity:activity-compose:1.9.3")
    implementation("androidx.lifecycle:lifecycle-runtime-compose:2.8.7")
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.foundation:foundation")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.ui:ui-tooling-preview")
    debugImplementation("androidx.compose.ui:ui-tooling")

    testImplementation("junit:junit:4.13.2")
    // capturas de tela da interface na JVM (./gradlew recordRoborazziDebug)
    testImplementation("org.robolectric:robolectric:4.18.1")
    testImplementation("io.github.takahirom.roborazzi:roborazzi:1.83.0")
    testImplementation("io.github.takahirom.roborazzi:roborazzi-compose:1.83.0")
    testImplementation("androidx.compose.ui:ui-test-junit4")
    debugImplementation("androidx.compose.ui:ui-test-manifest")
}
