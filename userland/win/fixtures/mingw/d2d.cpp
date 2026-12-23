/* Direct2D (ADR-0123): a render target on a DXGI surface (a Direct3D 11
 * texture read back through a staging texture) and one on a window (read
 * back with GetPixel). Solid, linear and radial gradient brushes, brush
 * opacity, anti-aliased and aliased fills, strokes and dashes, path
 * geometries with both fill modes, curves and arcs, transforms, clips,
 * bitmaps, geometry queries, DPI and the drawing-state errors.
 *
 * Written in C++ because the C declarations of MinGW's d2d1.h return
 * structures by value, where the Microsoft ABI of Direct2D passes the
 * address of the result.
 *
 * Exit code 77 when every check passes.
 */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <d3d11.h>
#include <d2d1.h>
#include <stdio.h>
#include <math.h>

static int failures;

#define CHECK(cond, what)                                   \
    do {                                                    \
        if (!(cond)) {                                      \
            printf("d2d.exe: FAILED: %s\n", what);          \
            failures++;                                     \
        }                                                   \
    } while (0)

#define OK(call) CHECK(SUCCEEDED(call), #call)

#define W 64
#define H 64

static ID3D11Device *dev;
static ID3D11DeviceContext *ctx;
static ID3D11Texture2D *texture, *readback;
static ID2D1Factory *factory;
static ID2D1RenderTarget *rt;
static unsigned char pixels[H][W][4]; /* blue, green, red, alpha */

static D2D1_COLOR_F colour(float r, float g, float b, float a)
{
    D2D1_COLOR_F c = {r, g, b, a};
    return c;
}

static D2D1_RECT_F rect(float l, float t, float r, float b)
{
    D2D1_RECT_F x = {l, t, r, b};
    return x;
}

static D2D1_POINT_2F pt(float x, float y)
{
    D2D1_POINT_2F p = {x, y};
    return p;
}

static D2D1_MATRIX_3X2_F identity(void)
{
    D2D1_MATRIX_3X2_F m = {1, 0, 0, 1, 0, 0};
    return m;
}

static void read_back(void)
{
    D3D11_MAPPED_SUBRESOURCE m;
    ctx->CopyResource(readback, texture);
    OK(ctx->Map(readback, 0, D3D11_MAP_READ, 0, &m));
    for (int y = 0; y < H; y++)
        memcpy(pixels[y], (unsigned char *)m.pData + y * m.RowPitch, W * 4);
    ctx->Unmap(readback, 0);
}

static ID2D1SolidColorBrush *solid(float r, float g, float b, float a)
{
    ID2D1SolidColorBrush *s = NULL;
    D2D1_COLOR_F c = colour(r, g, b, a);
    OK(rt->CreateSolidColorBrush(&c, NULL, &s));
    return s;
}

static void begin(float r, float g, float b)
{
    D2D1_COLOR_F c = colour(r, g, b, 1);
    D2D1_MATRIX_3X2_F m = identity();
    rt->BeginDraw();
    rt->SetTransform(&m);
    rt->SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
    rt->Clear(&c);
}

static void end(void)
{
    OK(rt->EndDraw(NULL, NULL));
    read_back();
}

static int is(int x, int y, int r, int g, int b)
{
    unsigned char *p = pixels[y][x];
    return p[2] == r && p[1] == g && p[0] == b;
}

static int count_red(int v)
{
    int n = 0;
    for (int y = 0; y < H; y++)
        for (int x = 0; x < W; x++)
            n += pixels[y][x][2] == v;
    return n;
}

static void solid_checks(void)
{
    ID2D1SolidColorBrush *red = solid(1, 0, 0, 1);
    begin(0, 0, 0.5f);
    D2D1_RECT_F r = rect(8, 8, 24, 24);
    rt->FillRectangle(&r, red);
    end();
    CHECK(count_red(255) == 256, "the rectangle covers 16 x 16 pixels");
    CHECK(is(8, 8, 255, 0, 0) && is(23, 23, 255, 0, 0), "rectangle corners");
    CHECK(is(7, 8, 0, 0, 128) && is(24, 23, 0, 0, 128) && is(8, 24, 0, 0, 128), "rectangle edges are exact");
    CHECK(pixels[0][0][3] == 255, "the clear colour is opaque");
    D2D1_COLOR_F got = red->GetColor();
    CHECK(got.r == 1 && got.g == 0 && got.a == 1, "GetColor");
    if (!failures)
        printf("d2d.exe: solid rectangle: 256 pixels red, edges exact\n");

    /* Opacity: half of white over black. */
    ID2D1SolidColorBrush *white = solid(1, 1, 1, 1);
    white->SetOpacity(0.5f);
    CHECK(white->GetOpacity() == 0.5f, "GetOpacity");
    begin(0, 0, 0);
    rt->FillRectangle(&r, white);
    end();
    CHECK(is(10, 10, 128, 128, 128), "half-opaque white over black");
    printf("d2d.exe: brush opacity: 0.5 gives %d %d %d\n", pixels[10][10][2], pixels[10][10][1], pixels[10][10][0]);
    white->Release();
    red->Release();
}

static void antialias_checks(void)
{
    ID2D1SolidColorBrush *white = solid(1, 1, 1, 1);
    D2D1_ELLIPSE e = {pt(32, 32), 16, 16};
    begin(0, 0, 0);
    rt->FillEllipse(&e, white);
    end();
    int sum = 0, partial = 0;
    for (int y = 0; y < H; y++)
        for (int x = 0; x < W; x++) {
            sum += pixels[y][x][2];
            partial += pixels[y][x][2] > 0 && pixels[y][x][2] < 255;
        }
    double area = sum / 255.0, want = 3.14159265 * 16 * 16;
    CHECK(fabs(area - want) < want / 100, "the ellipse covers pi r^2 pixels");
    CHECK(partial > 40, "edge pixels are partly covered");
    CHECK(is(32, 32, 255, 255, 255) && is(32, 15, 0, 0, 0), "inside and outside the ellipse");

    rt->BeginDraw();
    D2D1_COLOR_F black = colour(0, 0, 0, 1);
    rt->Clear(&black);
    rt->SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
    CHECK(rt->GetAntialiasMode() == D2D1_ANTIALIAS_MODE_ALIASED, "GetAntialiasMode");
    rt->FillEllipse(&e, white);
    end();
    partial = 0;
    for (int y = 0; y < H; y++)
        for (int x = 0; x < W; x++)
            partial += pixels[y][x][2] > 0 && pixels[y][x][2] < 255;
    CHECK(partial == 0, "aliased fills have hard edges");
    if (!failures)
        printf("d2d.exe: anti-aliased ellipse: area within 1%% of pi r^2, aliased one has hard edges\n");
    white->Release();
}

static ID2D1GradientStopCollection *black_to_white(D2D1_EXTEND_MODE extend)
{
    D2D1_GRADIENT_STOP s[2] = {{0, colour(0, 0, 0, 1)}, {1, colour(1, 1, 1, 1)}};
    ID2D1GradientStopCollection *g = NULL;
    OK(rt->CreateGradientStopCollection(s, 2, D2D1_GAMMA_2_2, extend, &g));
    return g;
}

static void gradient_checks(void)
{
    int before = failures;
    ID2D1GradientStopCollection *stops = black_to_white(D2D1_EXTEND_MODE_CLAMP);
    CHECK(stops->GetGradientStopCount() == 2, "GetGradientStopCount");
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES lp = {pt(0, 0), pt(64, 0)};
    ID2D1LinearGradientBrush *linear = NULL;
    OK(rt->CreateLinearGradientBrush(&lp, NULL, stops, &linear));
    D2D1_RECT_F all = rect(0, 0, 64, 64);
    begin(0, 0, 0);
    rt->FillRectangle(&all, linear);
    end();
    for (int x = 0; x < W; x++) {
        int want = (int)((x + 0.5) / 64 * 255 + 0.5), got = pixels[20][x][2];
        CHECK(abs(got - want) <= 1, "linear gradient value");
        CHECK(x == 0 || got >= pixels[20][x - 1][2], "linear gradient grows");
        CHECK(pixels[20][x][0] == got && pixels[40][x][2] == got, "linear gradient is grey and vertical");
    }
    D2D1_POINT_2F end_point = linear->GetEndPoint();
    CHECK(end_point.x == 64 && end_point.y == 0, "GetEndPoint");
    if (failures == before)
        printf("d2d.exe: linear gradient: black to white over 64 pixels\n");

    /* Mirror: the same ramp over half the width, then back. */
    ID2D1GradientStopCollection *mirror = black_to_white(D2D1_EXTEND_MODE_MIRROR);
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES half = {pt(0, 0), pt(32, 0)};
    ID2D1LinearGradientBrush *mirrored = NULL;
    OK(rt->CreateLinearGradientBrush(&half, NULL, mirror, &mirrored));
    begin(0, 0, 0);
    rt->FillRectangle(&all, mirrored);
    end();
    CHECK(pixels[5][31][2] > 245 && pixels[5][32][2] > 245 && pixels[5][63][2] < 10, "mirror extend");
    CHECK(abs(pixels[5][10][2] - pixels[5][53][2]) <= 1, "mirror is symmetric");

    before = failures;
    D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES rp = {pt(32, 32), pt(0, 0), 32, 32};
    D2D1_GRADIENT_STOP s[2] = {{0, colour(1, 1, 1, 1)}, {1, colour(0, 0, 0, 1)}};
    ID2D1GradientStopCollection *out = NULL;
    OK(rt->CreateGradientStopCollection(s, 2, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP, &out));
    ID2D1RadialGradientBrush *radial = NULL;
    OK(rt->CreateRadialGradientBrush(&rp, NULL, out, &radial));
    radial->SetRadiusX(16);
    CHECK(radial->GetRadiusX() == 16 && radial->GetRadiusY() == 32, "radial radii");
    radial->SetRadiusX(32);
    begin(0, 0, 0);
    rt->FillRectangle(&all, radial);
    end();
    CHECK(pixels[32][32][2] > 245, "radial centre is white");
    CHECK(pixels[0][0][2] == 0 && pixels[63][63][2] == 0, "radial corners are black");
    CHECK(abs(pixels[32][48][2] - 123) <= 3, "radial halfway is grey");
    CHECK(abs(pixels[32][48][2] - pixels[48][32][2]) <= 1, "radial is round");
    if (failures == before)
        printf("d2d.exe: radial gradient: white centre, black corners, round\n");
    radial->Release();
    out->Release();
    mirrored->Release();
    mirror->Release();
    linear->Release();
    stops->Release();
}

static int count_white(void)
{
    int n = 0;
    for (int y = 0; y < H; y++)
        for (int x = 0; x < W; x++)
            n += is(x, y, 255, 255, 255);
    return n;
}

static void stroke_checks(void)
{
    int before = failures;
    ID2D1SolidColorBrush *white = solid(1, 1, 1, 1);
    begin(0, 0, 0);
    rt->SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
    rt->DrawLine(pt(8, 32), pt(56, 32), white, 4, NULL);
    end();
    int line = count_white();
    CHECK(line == 4 * 48, "a 4-pixel line 48 pixels long");
    CHECK(is(8, 30, 255, 255, 255) && is(55, 33, 255, 255, 255) && is(56, 32, 0, 0, 0) && is(8, 29, 0, 0, 0),
          "line ends and sides");

    D2D1_STROKE_STYLE_PROPERTIES props = {D2D1_CAP_STYLE_FLAT, D2D1_CAP_STYLE_FLAT, D2D1_CAP_STYLE_FLAT,
                                          D2D1_LINE_JOIN_MITER, 10, D2D1_DASH_STYLE_CUSTOM, 0};
    float dashes[2] = {2, 2};
    ID2D1StrokeStyle *dashed = NULL;
    OK(factory->CreateStrokeStyle(&props, dashes, 2, &dashed));
    CHECK(dashed->GetDashesCount() == 2 && dashed->GetMiterLimit() == 10, "stroke style queries");
    begin(0, 0, 0);
    rt->SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
    rt->DrawLine(pt(8, 32), pt(56, 32), white, 4, dashed);
    end();
    int dash = count_white();
    CHECK(dash == line / 2, "dashes of 8 pixels with gaps of 8");
    CHECK(is(8, 32, 255, 255, 255) && is(16, 32, 0, 0, 0) && is(24, 32, 255, 255, 255), "dash pattern");

    D2D1_RECT_F r = rect(16, 16, 48, 48);
    begin(0, 0, 0);
    rt->SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
    rt->DrawRectangle(&r, white, 2, NULL);
    end();
    CHECK(is(16, 32, 255, 255, 255) && is(15, 32, 255, 255, 255) && is(17, 32, 0, 0, 0) && is(32, 32, 0, 0, 0),
          "a rectangle outline on its edges");
    if (failures == before)
        printf("d2d.exe: strokes: line %d pixels, dashed %d, rectangle outline\n", line, dash);
    dashed->Release();
    white->Release();
}

static void path_checks(void)
{
    int before = failures;
    ID2D1PathGeometry *path = NULL;
    ID2D1GeometrySink *sink = NULL;
    OK(factory->CreatePathGeometry(&path));
    OK(path->Open(&sink));
    /* Two squares, one inside the other, both clockwise. */
    D2D1_POINT_2F outer[3] = {pt(56, 8), pt(56, 56), pt(8, 56)};
    D2D1_POINT_2F inner[3] = {pt(44, 20), pt(44, 44), pt(20, 44)};
    sink->SetFillMode(D2D1_FILL_MODE_WINDING);
    sink->BeginFigure(pt(8, 8), D2D1_FIGURE_BEGIN_FILLED);
    sink->AddLines(outer, 3);
    sink->EndFigure(D2D1_FIGURE_END_CLOSED);
    sink->BeginFigure(pt(20, 20), D2D1_FIGURE_BEGIN_FILLED);
    sink->AddLines(inner, 3);
    sink->EndFigure(D2D1_FIGURE_END_CLOSED);
    OK(sink->Close());
    sink->Release();
    UINT32 figs = 0, segs = 0;
    OK(path->GetFigureCount(&figs));
    OK(path->GetSegmentCount(&segs));
    CHECK(figs == 2 && segs == 6, "figure and segment counts");
    CHECK((UINT)path->Open(&sink) == D2DERR_WRONG_STATE, "a path opens once");

    ID2D1SolidColorBrush *white = solid(1, 1, 1, 1);
    begin(0, 0, 0);
    rt->FillGeometry(path, white, NULL);
    end();
    CHECK(is(32, 32, 255, 255, 255) && is(10, 32, 255, 255, 255), "winding fills the middle");

    ID2D1PathGeometry *alternate = NULL;
    OK(factory->CreatePathGeometry(&alternate));
    OK(alternate->Open(&sink));
    sink->BeginFigure(pt(8, 8), D2D1_FIGURE_BEGIN_FILLED);
    sink->AddLines(outer, 3);
    sink->EndFigure(D2D1_FIGURE_END_CLOSED);
    sink->BeginFigure(pt(20, 20), D2D1_FIGURE_BEGIN_FILLED);
    sink->AddLines(inner, 3);
    sink->EndFigure(D2D1_FIGURE_END_CLOSED);
    OK(sink->Close());
    sink->Release();
    begin(0, 0, 0);
    rt->FillGeometry(alternate, white, NULL);
    end();
    CHECK(is(32, 32, 0, 0, 0) && is(10, 32, 255, 255, 255), "alternate leaves a hole");
    BOOL in = FALSE;
    OK(alternate->FillContainsPoint(pt(32, 32), NULL, D2D1_DEFAULT_FLATTENING_TOLERANCE, &in));
    CHECK(!in, "FillContainsPoint in the hole");
    OK(path->FillContainsPoint(pt(32, 32), NULL, D2D1_DEFAULT_FLATTENING_TOLERANCE, &in));
    CHECK(in, "FillContainsPoint with winding");
    if (failures == before)
        printf("d2d.exe: path fill modes: winding fills the middle, alternate leaves a hole\n");

    /* A half disc from an arc, closed by a line, and a quadratic bump. */
    before = failures;
    ID2D1PathGeometry *curves = NULL;
    OK(factory->CreatePathGeometry(&curves));
    OK(curves->Open(&sink));
    sink->BeginFigure(pt(16, 32), D2D1_FIGURE_BEGIN_FILLED);
    D2D1_ARC_SEGMENT arc = {pt(48, 32), {16, 16}, 0, D2D1_SWEEP_DIRECTION_CLOCKWISE, D2D1_ARC_SIZE_SMALL};
    sink->AddArc(&arc);
    sink->EndFigure(D2D1_FIGURE_END_CLOSED);
    OK(sink->Close());
    sink->Release();
    D2D1_RECT_F b;
    OK(curves->GetBounds(NULL, &b));
    CHECK(fabsf(b.left - 16) < 0.01f && fabsf(b.right - 48) < 0.01f && fabsf(b.top - 16) < 0.2f &&
              fabsf(b.bottom - 32) < 0.01f,
          "a clockwise arc from left to right goes over the top");
    float area = 0;
    OK(curves->ComputeArea(NULL, D2D1_DEFAULT_FLATTENING_TOLERANCE, &area));
    CHECK(fabsf(area - 402.1f) < 4, "the half disc's area");
    begin(0, 0, 0);
    rt->FillGeometry(curves, white, NULL);
    end();
    CHECK(is(32, 20, 255, 255, 255) && is(32, 40, 0, 0, 0), "the half disc is drawn above its chord");
    if (failures == before)
        printf("d2d.exe: arcs: a half disc over its chord, area pi r^2 / 2\n");
    curves->Release();
    alternate->Release();
    path->Release();
    white->Release();
}

static void geometry_checks(void)
{
    int before = failures;
    D2D1_RECT_F r = rect(0, 0, 10, 20);
    ID2D1RectangleGeometry *g = NULL;
    OK(factory->CreateRectangleGeometry(&r, &g));
    float area = 0, length = 0;
    OK(g->ComputeArea(NULL, D2D1_DEFAULT_FLATTENING_TOLERANCE, &area));
    OK(g->ComputeLength(NULL, D2D1_DEFAULT_FLATTENING_TOLERANCE, &length));
    CHECK(area == 200 && length == 60, "rectangle area and length");
    D2D1_MATRIX_3X2_F twice = {2, 0, 0, 2, 5, 0};
    D2D1_RECT_F b;
    OK(g->GetBounds(&twice, &b));
    CHECK(b.left == 5 && b.top == 0 && b.right == 25 && b.bottom == 40, "bounds under a transform");
    BOOL in = FALSE;
    OK(g->StrokeContainsPoint(pt(10, 10), 2, NULL, NULL, D2D1_DEFAULT_FLATTENING_TOLERANCE, &in));
    CHECK(in, "StrokeContainsPoint on the edge");
    OK(g->StrokeContainsPoint(pt(5, 10), 2, NULL, NULL, D2D1_DEFAULT_FLATTENING_TOLERANCE, &in));
    CHECK(!in, "StrokeContainsPoint inside");
    OK(g->GetWidenedBounds(4, NULL, NULL, D2D1_DEFAULT_FLATTENING_TOLERANCE, &b));
    CHECK(b.left == -2 && b.right == 12, "widened bounds");

    ID2D1TransformedGeometry *moved = NULL;
    OK(factory->CreateTransformedGeometry(g, &twice, &moved));
    OK(moved->GetBounds(NULL, &b));
    CHECK(b.left == 5 && b.right == 25, "a transformed geometry");
    ID2D1Geometry *source = NULL;
    moved->GetSourceGeometry(&source);
    CHECK(source == g, "GetSourceGeometry");
    if (source)
        source->Release();
    moved->Release();

    D2D1_ELLIPSE e = {pt(0, 0), 10, 5};
    ID2D1EllipseGeometry *eg = NULL;
    OK(factory->CreateEllipseGeometry(&e, &eg));
    OK(eg->FillContainsPoint(pt(9, 0), NULL, D2D1_DEFAULT_FLATTENING_TOLERANCE, &in));
    CHECK(in, "inside the ellipse");
    OK(eg->FillContainsPoint(pt(8, 4), NULL, D2D1_DEFAULT_FLATTENING_TOLERANCE, &in));
    CHECK(!in, "outside the ellipse");
    OK(eg->ComputeArea(NULL, D2D1_DEFAULT_FLATTENING_TOLERANCE, &area));
    CHECK(fabsf(area - 157.08f) < 1.5f, "ellipse area");
    eg->Release();
    g->Release();
    if (failures == before)
        printf("d2d.exe: geometry queries: area, length, bounds, hit tests\n");
}

static void transform_checks(void)
{
    int before = failures;
    ID2D1SolidColorBrush *white = solid(1, 1, 1, 1);
    D2D1_MATRIX_3X2_F rot, inv;
    D2D1MakeRotateMatrix(90, pt(32, 32), &rot);
    inv = rot;
    CHECK(D2D1IsMatrixInvertible(&rot) && D2D1InvertMatrix(&inv), "the rotation inverts");
    D2D1_RECT_F r = rect(40, 28, 56, 36);
    begin(0, 0, 0);
    rt->SetTransform(&rot);
    rt->FillRectangle(&r, white);
    end();
    /* (48, 32) turns clockwise to (32, 48). */
    CHECK(is(32, 48, 255, 255, 255) && is(48, 32, 0, 0, 0), "a rotated rectangle");
    D2D1_MATRIX_3X2_F got;
    rt->GetTransform(&got);
    CHECK(fabsf(got._21 + 1) < 1e-5f && fabsf(got._12 - 1) < 1e-5f, "GetTransform");

    /* An axis-aligned clip: Clear and fills stay inside it. */
    D2D1_RECT_F clip = rect(16, 16, 48, 48), all = rect(0, 0, 64, 64);
    D2D1_COLOR_F green = colour(0, 1, 0, 1);
    begin(0, 0, 0);
    rt->PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_ALIASED);
    rt->Clear(&green);
    rt->PopAxisAlignedClip();
    rt->FillRectangle(&r, white);
    end();
    CHECK(is(16, 16, 0, 255, 0) && is(47, 47, 0, 255, 0) && is(15, 16, 0, 0, 0) && is(48, 47, 0, 0, 0),
          "the clip bounds the clear");

    /* DPI: 192 dots per inch halves the size in DIPs and doubles shapes. */
    rt->SetDpi(192, 192);
    D2D1_SIZE_F s = rt->GetSize();
    D2D1_SIZE_U px = rt->GetPixelSize();
    CHECK(s.width == 32 && s.height == 32 && px.width == 64, "GetSize at 192 DPI");
    D2D1_RECT_F quarter = rect(0, 0, 16, 16);
    begin(0, 0, 0);
    rt->FillRectangle(&quarter, white);
    end();
    CHECK(count_white() == 32 * 32, "a 16-DIP square is 32 pixels at 192 DPI");
    rt->SetDpi(96, 96);
    (void)all;
    if (failures == before)
        printf("d2d.exe: transforms: rotation, clip, 192 DPI\n");
    white->Release();
}

static void bitmap_checks(void)
{
    int before = failures;
    /* Premultiplied B8G8R8A8: red, green / blue, white. */
    unsigned int texels[4] = {0xffff0000, 0xff00ff00, 0xff0000ff, 0xffffffff};
    D2D1_BITMAP_PROPERTIES bp = {{DXGI_FORMAT_B8G8R8A8_UNORM, D2D1_ALPHA_MODE_PREMULTIPLIED}, 96, 96};
    ID2D1Bitmap *bm = NULL;
    D2D1_SIZE_U size = {2, 2};
    OK(rt->CreateBitmap(size, texels, 8, &bp, &bm));
    D2D1_RECT_F dest = rect(0, 0, 32, 32);
    begin(0, 0, 0);
    rt->DrawBitmap(bm, &dest, 1, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, NULL);
    end();
    CHECK(is(0, 0, 255, 0, 0) && is(31, 0, 0, 255, 0) && is(0, 31, 0, 0, 255) && is(31, 31, 255, 255, 255) &&
              is(15, 15, 255, 0, 0) && is(16, 16, 255, 255, 255) && is(32, 0, 0, 0, 0),
          "a 2x2 bitmap stretched to 32x32");
    D2D1_SIZE_U got = bm->GetPixelSize();
    CHECK(got.width == 2 && got.height == 2, "bitmap GetPixelSize");
    bm->Release();
    if (failures == before)
        printf("d2d.exe: bitmaps: 2x2 stretched to 32x32, nearest neighbour\n");
}

static void state_checks(void)
{
    int before = failures;
    CHECK((UINT)rt->EndDraw(NULL, NULL) == D2DERR_WRONG_STATE, "EndDraw without BeginDraw");
    rt->BeginDraw();
    rt->SetTags(7, 8);
    D2D1_RECT_F r = rect(0, 0, 1, 1);
    rt->PopAxisAlignedClip();
    D2D1_TAG a = 0, b = 0;
    CHECK((UINT)rt->EndDraw(&a, &b) == D2DERR_POP_CALL_DID_NOT_MATCH_PUSH && a == 7 && b == 8,
          "EndDraw reports the first error and its tags");
    rt->BeginDraw();
    rt->PushAxisAlignedClip(&r, D2D1_ANTIALIAS_MODE_ALIASED);
    CHECK((UINT)rt->EndDraw(NULL, NULL) == D2DERR_PUSH_POP_UNBALANCED, "an unpopped clip");
    D2D1_PIXEL_FORMAT f = rt->GetPixelFormat();
    CHECK(f.format == DXGI_FORMAT_B8G8R8A8_UNORM && f.alphaMode == D2D1_ALPHA_MODE_PREMULTIPLIED, "GetPixelFormat");
    if (failures == before)
        printf("d2d.exe: drawing state: errors and tags reported by EndDraw\n");
}

static void window_checks(void)
{
    int before = failures;
    WNDCLASSW wc = {};
    wc.lpfnWndProc = DefWindowProcW;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"FoddiD2D";
    RegisterClassW(&wc);
    HWND window = CreateWindowExW(0, wc.lpszClassName, L"Direct2D", WS_OVERLAPPEDWINDOW, CW_USEDEFAULT, CW_USEDEFAULT,
                                  300, 200, NULL, NULL, wc.hInstance, NULL);
    CHECK(window != NULL, "CreateWindowEx");
    ShowWindow(window, SW_SHOW);
    UpdateWindow(window);
    RECT client;
    GetClientRect(window, &client);

    D2D1_RENDER_TARGET_PROPERTIES props = {D2D1_RENDER_TARGET_TYPE_DEFAULT,
                                           {DXGI_FORMAT_UNKNOWN, D2D1_ALPHA_MODE_UNKNOWN}, 0, 0,
                                           D2D1_RENDER_TARGET_USAGE_NONE, D2D1_FEATURE_LEVEL_DEFAULT};
    D2D1_HWND_RENDER_TARGET_PROPERTIES hp = {window, {0, 0}, D2D1_PRESENT_OPTIONS_NONE};
    ID2D1HwndRenderTarget *target = NULL;
    OK(factory->CreateHwndRenderTarget(&props, &hp, &target));
    if (target) {
        D2D1_SIZE_U s = target->GetPixelSize();
        CHECK(s.width == (UINT32)client.right && s.height == (UINT32)client.bottom, "the target has the client size");
        CHECK(target->GetHwnd() == window, "GetHwnd");
        ID2D1SolidColorBrush *b = NULL;
        D2D1_COLOR_F orange = colour(1, 0.5f, 0, 1), navy = colour(0, 0, 0.5f, 1);
        OK(target->CreateSolidColorBrush(&orange, NULL, &b));
        D2D1_ROUNDED_RECT rr = {rect(20, 20, 120, 80), 10, 10};
        target->BeginDraw();
        target->Clear(&navy);
        target->FillRoundedRectangle(&rr, b);
        OK(target->EndDraw(NULL, NULL));
        HDC dc = GetDC(window);
        CHECK(GetPixel(dc, 70, 50) == RGB(255, 128, 0), "the window shows the fill");
        CHECK(GetPixel(dc, 21, 21) == RGB(0, 0, 128), "rounded corners");
        CHECK(GetPixel(dc, 150, 100) == RGB(0, 0, 128), "the window shows the clear colour");
        ReleaseDC(window, dc);
        b->Release();
        target->Release();
    }
    DestroyWindow(window);
    if (failures == before)
        printf("d2d.exe: window target: rounded rectangle shown in the client area\n");
}

int main(void)
{
    D3D_FEATURE_LEVEL level;
    OK(D3D11CreateDevice(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, D3D11_CREATE_DEVICE_BGRA_SUPPORT, NULL, 0,
                         D3D11_SDK_VERSION, &dev, &level, &ctx));
    if (!dev)
        return 1;
    D3D11_TEXTURE2D_DESC d = {W, H, 1, 1, DXGI_FORMAT_B8G8R8A8_UNORM, {1, 0}, D3D11_USAGE_DEFAULT,
                              D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE, 0, 0};
    OK(dev->CreateTexture2D(&d, NULL, &texture));
    d.Usage = D3D11_USAGE_STAGING;
    d.BindFlags = 0;
    d.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    OK(dev->CreateTexture2D(&d, NULL, &readback));

    OK(D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, __uuidof(ID2D1Factory), NULL, (void **)&factory));
    if (!factory)
        return 1;
    float dx = 0, dy = 0;
    factory->GetDesktopDpi(&dx, &dy);
    CHECK(dx == 96 && dy == 96, "GetDesktopDpi");
    IDXGISurface *surface = NULL;
    OK(texture->QueryInterface(__uuidof(IDXGISurface), (void **)&surface));
    D2D1_RENDER_TARGET_PROPERTIES props = {D2D1_RENDER_TARGET_TYPE_DEFAULT,
                                           {DXGI_FORMAT_B8G8R8A8_UNORM, D2D1_ALPHA_MODE_PREMULTIPLIED}, 0, 0,
                                           D2D1_RENDER_TARGET_USAGE_NONE, D2D1_FEATURE_LEVEL_DEFAULT};
    OK(factory->CreateDxgiSurfaceRenderTarget(surface, &props, &rt));
    surface->Release();
    if (!rt)
        return 1;

    solid_checks();
    antialias_checks();
    gradient_checks();
    stroke_checks();
    path_checks();
    geometry_checks();
    transform_checks();
    bitmap_checks();
    state_checks();
    window_checks();

    rt->Release();
    CHECK(factory->Release() == 0, "the factory is gone");
    texture->Release();
    readback->Release();
    ctx->Release();
    CHECK(dev->Release() == 0, "the device is gone");
    if (failures) {
        printf("d2d.exe: %d check(s) FAILED\n", failures);
        return 1;
    }
    printf("d2d.exe: All Direct2D checks passed\n");
    return 77;
}
