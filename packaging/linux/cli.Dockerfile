# BuildKit selects the unpacked CLI release for the target platform. Include the
# whole CLI directory so its licences and attribution travel with the binary.
FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f
ARG TARGETARCH
COPY cli-${TARGETARCH}/ /opt/pdfcraft/
USER 65532:65532
ENTRYPOINT ["/opt/pdfcraft/pdfcraft-cli"]
CMD ["--help"]
