// IDE 自动化测试：用 JetBrains 的 IDE Starter + Driver 起一个真的 IntelliJ IDEA，装上本次 buildPlugin 打出的插件包
// 和 LSP4IJ，打开 fixtures/ue-project，检查语义着色、跳转、格式化、emmylua_ls 被杀后自动恢复。
// 只由 `./gradlew :modules:ide-tests:ideTest` 运行（CI 的 ide-tests.yml），不跟着 `gradlew test` 跑。
import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    id("org.jetbrains.kotlin.jvm")
}

repositories {
    mavenCentral()
    maven("https://www.jetbrains.com/intellij-repository/releases")
    maven("https://cache-redirector.jetbrains.com/intellij-dependencies")
    maven("https://download.jetbrains.com/teamcity-repository")
}

// 测试放在单独的源码集 src/ideTest：`gradlew test` 不会编它、也不会去下 Starter 的依赖
val ideTestSources = sourceSets.create("ideTest")

// Starter / Driver 和被测 IDE 用同一个大版本（编译用的 2025.2 = 252）
val starterVersion = providers.gradleProperty("ideStarterVersion").getOrElse("252.+")
val testedIdeVersion = providers.gradleProperty("ideTestVersion").getOrElse("2025.2")
val lsp4ijVersion = rootProject.providers.gradleProperty("lsp4ijTestVersion").getOrElse("0.30.1")

dependencies {
    "ideTestImplementation"("com.jetbrains.intellij.tools:ide-starter-squashed:$starterVersion")
    "ideTestImplementation"("com.jetbrains.intellij.tools:ide-starter-junit5:$starterVersion")
    "ideTestImplementation"("com.jetbrains.intellij.tools:ide-starter-driver:$starterVersion")
    "ideTestImplementation"("com.jetbrains.intellij.driver:driver-client:$starterVersion")
    "ideTestImplementation"("com.jetbrains.intellij.driver:driver-sdk:$starterVersion")
    "ideTestImplementation"("com.jetbrains.intellij.driver:driver-model:$starterVersion")
    "ideTestImplementation"("org.junit.jupiter:junit-jupiter:5.10.2")
    "ideTestRuntimeOnly"("org.junit.platform:junit-platform-launcher:1.10.2")
    "ideTestImplementation"("org.kodein.di:kodein-di-jvm:7.20.2")
    "ideTestImplementation"(kotlin("stdlib"))
}

kotlin {
    compilerOptions {
        jvmTarget.set(JvmTarget.JVM_21)
        // Starter 可能用更新的 Kotlin 编译
        freeCompilerArgs.add("-Xskip-metadata-version-check")
    }
}

java {
    sourceCompatibility = JavaVersion.VERSION_21
    targetCompatibility = JavaVersion.VERSION_21
}

val ideTest by tasks.registering(Test::class) {
    description = "Starts a real IntelliJ IDEA with the built plugin and checks highlighting, navigation, formatting and recovery."
    group = "verification"
    testClassesDirs = ideTestSources.output.classesDirs
    classpath = ideTestSources.runtimeClasspath
    useJUnitPlatform()
    dependsOn(":buildPlugin")
    val pluginZip = rootProject.tasks.named<Zip>("buildPlugin").flatMap { it.archiveFile }
    inputs.file(pluginZip)
    systemProperty("emmylua.fixture", layout.projectDirectory.dir("fixtures/ue-project").asFile.absolutePath)
    systemProperty("ide.test.version", testedIdeVersion)
    systemProperty("lsp4ij.version", lsp4ijVersion)
    doFirst {
        systemProperty("path.to.build.plugin", pluginZip.get().asFile.absolutePath)
    }
    maxHeapSize = "2g"
    outputs.upToDateWhen { false }
    testLogging {
        events("passed", "failed", "skipped", "standard_out", "standard_error")
        exceptionFormat = org.gradle.api.tasks.testing.logging.TestExceptionFormat.FULL
    }
}
