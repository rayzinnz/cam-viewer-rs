use std::sync::Arc;

use dvrip_rs::PTZCommand;
use hhmmss::Hhmmss;
use iced::alignment::{Horizontal, Vertical};
use iced::time::{self, Duration, Instant, seconds};
use iced::widget::{Container, Stack, button, column, container, mouse_area, row, stack, text};
use iced::{Font, Renderer, Theme, color, font, window};
use iced::{Element, Length, Subscription, Task};
use iced_fonts::{lucide, LUCIDE_FONT_BYTES};
use iced_video_player::{Video, VideoPlayer};
use log::*;
use url::Url;

use crate::camera::{CameraInfo, get_camera_info, sync_camera_time};
use crate::network::scan_subnet;

mod camera;
mod network;

fn main() -> iced::Result {
    helper_lib::setup_logger(LevelFilter::Debug, true, None, "cam_viewer_rs", "cosmic_text,html5ever,iced,naga,sctk,tracing,wgpu_core,wgpu_hal,winit");

    iced::application(CamViewer::init, CamViewer::update, CamViewer::view)
        .subscription(CamViewer::subscription)
        .title(CamViewer::title)
        .font(LUCIDE_FONT_BYTES)
        .run()
}

#[derive(Clone, Debug)]
struct VideoInfo {
    serial_no: String,
    ip: String,
    url: String,
    title: String,
    has_ptx: bool,
    last_frame_instant: Instant,
    video: Arc<Option<Video>>,
    empty_slot_text: String,
    moving_direction: Option<PTZCommand>
}

impl Default for VideoInfo {
    fn default() -> Self {
        Self {
            serial_no: String::new(),
            ip: String::new(),
            url: String::new(),
            title: String::new(),
            has_ptx: true,
            last_frame_instant: Instant::now(),
            video: None.into(),
            empty_slot_text: String::from("Starting up..."),
            moving_direction: None,
        }
    }
}

struct CamViewer {
    video_infos: Vec<VideoInfo>,
    last_redraw_requested: Instant,
}

#[derive(Debug, Clone)]
enum Message {
    NoneOk(()),
    Tick(()),
    OnNewFrame(Instant, String),
    OnCamError(String, String),
    RedrawRequested(Instant),
    GotCameraInfo(Vec<CameraInfo>),
    CameraConnected(VideoInfo),
    MovePress(PTZCommand, String),
    MoveRelease(String),
}

impl Default for CamViewer {
    fn default() -> Self {
        trace!("check");
        
        let video_infos = vec![
            // cam 1, front door
            VideoInfo {
                serial_no: "769667d01ebf619a".to_string(),
                ..Default::default()
            },
            // cam 2, driveway
            VideoInfo {
                serial_no: "d1762ae4470a9485".to_string(),
                ..Default::default()
            },
            // cam 5, driveway 2
            VideoInfo {
                serial_no: "58aa81c77657c7b2".to_string(),
                ..Default::default()
            },
            // cam 3, back
            VideoInfo {
                serial_no: "7f03583068bf0695".to_string(),
                ..Default::default()
            },
            // cam 4, back high
            VideoInfo {
                serial_no: "7fb52730db914b51hbr3".to_string(),
                ..Default::default()
            },
        ];

        Self {
            video_infos: video_infos,
            last_redraw_requested: Instant::now(),
        }
    }
}

impl CamViewer {
    fn title(&self) -> String {
        "RTSP Camera Viewer".to_string()
    }

    fn init() -> (Self, Task<Message>) {
        (
            Self::default(),
            Task::done(Message::Tick(())), // <--- Triggers at exactly 0 seconds
        )
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::NoneOk(_) => {
                Task::none()
            },
            Message::Tick(_) => {
                //ignore tick if off screen
                if self.last_redraw_requested.elapsed() > Duration::from_secs(1) {
                    debug!("Window is off-screen, so do not process tick.");
                    return Task::none();
                }
                //remove any disconnected
                for mut_video_info in self.video_infos.iter_mut() {
                    if mut_video_info.video.is_some() && mut_video_info.last_frame_instant.elapsed() > Duration::from_secs(5) {
                        warn!("{} ({}) at {} has not had a frame update for at least 5 seconds. Disconnecting.", mut_video_info.title, mut_video_info.serial_no, mut_video_info.ip);
                        mut_video_info.video = None.into();
                    } else {
                        mut_video_info.empty_slot_text = format!("No video for cam: {}\n{} at {} not seen for {}",
                            mut_video_info.serial_no,
                            mut_video_info.title,
                            mut_video_info.ip,
                            mut_video_info.last_frame_instant.elapsed().hhmmss()
                        );
                    }
                }
                //check for cameras
                Task::perform(get_camera_infos(), Message::GotCameraInfo)
            },
            Message::GotCameraInfo(camera_infos) => {
                let mut tasks = Vec::new();
                for mut_video_info in self.video_infos.iter_mut() {
                    if mut_video_info.video.is_none() {
                        //find returned value
                        if let Some(camera_info) = camera_infos.iter().find(|ci| ci.serial_no==mut_video_info.serial_no) {
                            let url = format!("rtsp://{}:554/user={}_password={}_channel=1_stream=0a&protocol=unicast.sdp?real_stream&protocols=tcp",
                                camera_info.ip,
                                camera::USER,
                                camera::PASSWORD,
                            );
                            mut_video_info.url = url;
                            mut_video_info.ip = camera_info.ip.to_string();
                            mut_video_info.title = camera_info.title.to_string();
                            mut_video_info.has_ptx = camera_info.has_ptz;

                            //now get video, Task per camera for parallel connection
                            tasks.push(Task::perform(connect_camera(mut_video_info.clone()), Message::CameraConnected));
                            
                        } else {
                            //error!("Found camera with serial_no = '{}', but this has not been explicitly defined as a camera.", mut_video_info.serial_no);
                            error!("Camera defined with serial_no = '{}', but this was not found on the network.", mut_video_info.serial_no);
                        }
                    }
                }
                Task::batch(tasks)
            },
            Message::CameraConnected(video_info) => {
                //link returned video to self
                if let Some(mut_video_info) = self.get_mut_video_info_from_serial_no(&video_info.serial_no) {
                    if video_info.video.is_some() {
                        mut_video_info.video = video_info.video.clone();
                    }

                    if mut_video_info.title.is_empty() {
                        mut_video_info.empty_slot_text = format!("No video for cam: {}\nNot found on network for {}",
                            mut_video_info.serial_no,
                            mut_video_info.last_frame_instant.elapsed().hhmmss(),
                        );
                    } else {
                        mut_video_info.empty_slot_text = format!("No video for cam: {}\n{} at {} not seen for {}",
                            mut_video_info.serial_no,
                            mut_video_info.title,
                            mut_video_info.ip,
                            mut_video_info.last_frame_instant.elapsed().hhmmss()
                        );
                    }
                    if let Some(move_direction) = mut_video_info.moving_direction {
                        mut_video_info.moving_direction = None;
                        let ip = mut_video_info.ip.clone();
                        return Task::perform(async move { camera::ptz_camera_stop(&ip, move_direction).await }, Message::NoneOk);
                    }
                }

                Task::none()
            },
            Message::OnNewFrame(now, serial_no) => {
                if let Some(mut_video_info) = self.get_mut_video_info_from_serial_no(&serial_no) {
                    mut_video_info.last_frame_instant = now;
                };
                Task::none()
            },
             Message::OnCamError(serial_no, e) => {
                if let Some(mut_video_info) = self.get_mut_video_info_from_serial_no(&serial_no) {
                    error!("Error from stream on cam {} ({}, {}) Error: {}", mut_video_info.ip, mut_video_info.title, serial_no, e);
                };
                Task::none()
            },
            Message::RedrawRequested(now) => {
                self.last_redraw_requested = now;
                Task::none()
            },
            Message::MovePress(move_direction, serial_no) => {
                debug!("cam {} press move {:?}", serial_no, move_direction);
                if let Some(mut_video_info) = self.get_mut_video_info_from_serial_no(&serial_no) {
                    mut_video_info.moving_direction = Some(move_direction.clone());
                    let ip = mut_video_info.ip.clone();
                    Task::perform(async move { camera::ptz_camera_start(&ip, move_direction).await }, Message::NoneOk)
                } else {
                    Task::none()
                }
            },
            Message::MoveRelease(serial_no) => {
                debug!("cam {} move release", serial_no);
                if let Some(mut_video_info) = self.get_mut_video_info_from_serial_no(&serial_no) {
                    if let Some(move_direction) = mut_video_info.moving_direction {
                        mut_video_info.moving_direction = None;
                        let ip = mut_video_info.ip.clone();
                        Task::perform(async move { camera::ptz_camera_stop(&ip, move_direction).await }, Message::NoneOk)
                    } else {
                        Task::none()
                    }
                } else {
                    Task::none()
                }
            }
        }
    }

    fn view(&self) -> Element<'_, Message> {
        let mut player_conts: Vec<(String, Container<Message>)> = Vec::new();
        for video_info in &self.video_infos {
            let video_deref_arc = &*video_info.video;
            if let Some(video) = video_deref_arc {
                let player: VideoPlayer<'_, Message> = VideoPlayer::new(video)
                    .on_new_frame(Message::OnNewFrame(Instant::now(), video_info.serial_no.clone()))
                    .on_error(|e| Message::OnCamError(video_info.serial_no.clone(), e.to_string()));
                let player_cont = container(player).width(Length::Fill).height(Length::Fill).center_x(Length::Fill).center_y(Length::Fill);
                let player_cont_comp: Container<Message>;
                if video_info.has_ptx {
                    player_cont_comp =             container(
                            column![
                                mouse_area(button(lucide::arrow_up()))
                                .on_press(Message::MovePress(PTZCommand::DirectionUp, video_info.serial_no.clone()))
                                .on_release(Message::MoveRelease(video_info.serial_no.clone())),
                                row![
                                    mouse_area(button(lucide::arrow_left()))
                                    .on_press(Message::MovePress(PTZCommand::DirectionLeft, video_info.serial_no.clone()))
                                    .on_release(Message::MoveRelease(video_info.serial_no.clone())),
                                    player_cont,
                                    mouse_area(button(lucide::arrow_right()))
                                    .on_press(Message::MovePress(PTZCommand::DirectionRight, video_info.serial_no.clone()))
                                    .on_release(Message::MoveRelease(video_info.serial_no.clone())),
                                ].align_y(Vertical::Center),
                                mouse_area(button(lucide::arrow_down()))
                                .on_press(Message::MovePress(PTZCommand::DirectionDown, video_info.serial_no.clone()))
                                .on_release(Message::MoveRelease(video_info.serial_no.clone())),
                            ].align_x(Horizontal::Center)
                        )
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .center_x(Length::Fill)
                            .center_y(Length::Fill)
                            .into();
                } else {
                    player_cont_comp = player_cont;
                }
                player_conts.push((format!("{}\n{}\n{}", video_info.serial_no, video_info.title, video_info.ip), player_cont_comp));
            } else {
                //space filler
                player_conts.push((format!("{}\n{}\n{}", video_info.serial_no, video_info.title, video_info.ip),
                    container(text(&video_info.empty_slot_text))
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .center_x(Length::Fill)
                    .center_y(Length::Fill)
                    .into()
                ));
            }
        }
        
        let num_cols = 3;

        // Break the vector into chunks of length x (columns)
        let rows = player_conts
            .into_iter()
            .fold(Vec::new(), |mut acc: Vec<Vec<Element<'_, Message>>>, item| {
                if acc.last().map_or(true, |row| row.len() == num_cols) {
                    acc.push(vec![stack![
                            item.1,
                            bordered_text(item.0),
                        ].into()]);
                } else {
                    acc.last_mut().unwrap().push(
                        stack![
                            item.1,
                            bordered_text(item.0),
                        ].into()
                    );
                }
                acc
            });

        // Build rows containing columns
        let grid_column = rows.into_iter().fold(column!().spacing(10), |col, row_items| {
            let r = row(row_items).spacing(10);
            col.push(r)
        });

        grid_column.into()

    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::batch(vec![
            //check every few seconds for camera changes
            time::every(seconds(4)).map(|_| Message::Tick(())),

            window::frames().map(Message::RedrawRequested),
        ])
    }

    fn get_mut_video_info_from_serial_no(&mut self, serial_no: &str) -> Option<&mut VideoInfo> {
        self.video_infos.iter_mut().find(|vi| vi.serial_no==serial_no)
    }

}

fn bordered_text(string: String) -> Stack<'static, Message, Theme, Renderer> {
    let bold_font = Font {weight: font::Weight::Semibold, ..Font::DEFAULT};
    let font_sep = 1.0f32;
    stack![
        container(text(string.clone()).font(bold_font).color(color!(0x000000))).padding([0.0,0.0]),
        container(text(string.clone()).font(bold_font).color(color!(0x000000))).padding([0.0,font_sep*2.0]),
        container(text(string.clone()).font(bold_font).color(color!(0x000000))).padding([font_sep*2.0,0.0]),
        container(text(string.clone()).font(bold_font).color(color!(0x000000))).padding([font_sep*2.0,font_sep*2.0]),
        container(text(string).font(bold_font).color(color!(0xffffff))).padding([font_sep,font_sep]),
    ]
}

async fn get_camera_infos() -> Vec<CameraInfo> {
    let mut camera_infos:Vec<CameraInfo> = Vec::new();
    //add any new
    let camera_ips = scan_subnet();
    info!("Found {} RTSP camera(s) on port 554:", camera_ips.len());
    
    // let rt = Runtime::new().unwrap();
    for ip in camera_ips {
        // match rt.block_on(get_camera_info(&ip)) {
        match get_camera_info(&ip).await {
            Ok(camera_info) => {
                info!("camera_info: {:?}", camera_info);
                camera_infos.push(camera_info);
            },
            Err(e) => {
                error!("Could not get camera info for {ip}: {e}")
            }
        }
    }

    camera_infos
}

async fn connect_camera(video_info: VideoInfo) -> VideoInfo {
    if let Ok(_) = sync_camera_time(&video_info.ip).await {
        info!("Time on camera {} ({}) synced with computer", video_info.ip, video_info.title);
    }
    info!("Connecting to {}", video_info.url);
    match Video::new(&Url::parse(&video_info.url).unwrap()) {
        Ok(mut video) => {
            video.set_volume(0.0);
            VideoInfo { 
                serial_no: video_info.serial_no.to_string(),
                video: Some(video).into(),
                ..Default::default()
            }
        },
        Err(e) => {
            error!("Could not connect to {}\nError: {}", video_info.url, e);
            VideoInfo { 
                serial_no: video_info.serial_no.to_string(),
                ..Default::default()
            }
        }
    }
}
