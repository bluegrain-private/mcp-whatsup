FROM quay.io/keycloak/keycloak:26.8.1@sha256:79c623a22abacf3fe6c00a5fb30f5b7843d717b234033b80995891c06116d244 AS upstream
FROM eclipse-temurin:21-jdk-jammy@sha256:b97565d4bb367c8fabfd2b3bf580c95e6e58fd4959ef81b5f8c3ac3c616256a1 AS build
COPY --from=upstream /opt/keycloak/lib/lib/main/ /classpath/
COPY --from=upstream /opt/keycloak/lib/lib/boot/ /classpath/
WORKDIR /source
COPY compat/ ./
RUN mkdir /classes && javac --release 21 -cp '/classpath/*' -d /classes $(find src test -name '*.java') \
 && cp -r resources/* /classes/ \
 && java -ea -cp '/classes:/classpath/*' dev.whatsup.auth.MetadataTest \
 && jar --create --date=2026-10-17T00:00:00Z --file /whatsup-cimd.jar -C /classes dev/whatsup/auth/CompatibleCimdExecutor.class -C /classes dev/whatsup/auth/CompatibleCimdExecutorFactory.class -C /classes META-INF
FROM upstream
COPY --from=build --chown=keycloak:keycloak /whatsup-cimd.jar /opt/keycloak/providers/whatsup-cimd.jar
