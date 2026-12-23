# The image that a release publishes: the server that the release has built
# already, and nothing else. To build an image from the source, use the
# Dockerfile in the main folder.
FROM scratch
ARG TARGETARCH
COPY ${TARGETARCH}/quelld ${TARGETARCH}/quell ${TARGETARCH}/LICENSE /
ENV QUELL_LISTEN=0.0.0.0:8080
EXPOSE 8080
USER 65532:65532
HEALTHCHECK --interval=30s --timeout=5s --start-period=2s CMD ["/quelld", "--check"]
STOPSIGNAL SIGTERM
ENTRYPOINT ["/quelld"]
